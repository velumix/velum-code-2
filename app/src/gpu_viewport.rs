//! Native WebGPU / `wgpu` (DX12 / Vulkan) viewport embedded directly inside
//! VelumCode's GPUI Split Preview via a bounds-synced child Win32 `HWND`.
//!
//! Zero browser, zero WebView2 — runs on a dedicated GPU render thread and
//! sleeps on a `Condvar` (0.0% idle CPU/GPU) whenever hidden, paused, or idle:
//! - **Live `.wgsl` Shader Playground**: hot-reloads fragment shaders as you
//!   type with `resolution`, `time`, `frame`, `mouse` uniforms, FPS/frame-time
//!   HUD, and non-panicking `wgpu` validation error reporting.
//! - **Native 3D PBR Model Viewer (`.glb`, `.gltf`, `.obj`)**: loads multi-material
//!   meshes with embedded PBR textures (albedo, metallic-roughness, normal maps)
//!   and `.mtl` diffuse maps, Cook-Torrance GGX shading, toggleable ground grid,
//!   Lit / Wireframe / Normals modes, mouse orbit/pan/zoom, and mesh stats.
//! - **Compute Shader Runner (`@compute`)**: dispatches WGSL compute kernels
//!   over a 256-element `storage, read_write` buffer + uniforms, reads back the
//!   results for live `f32`/`hex` inspection, and renders a live GPU heatmap.
//! - **Live PNG Snapshot**: renders the current GPU viewport into an offscreen
//!   `COPY_SRC` target and saves a PNG ready to attach directly to Velum Agent.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, LazyLock, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use bytemuck::{Pod, Zeroable};
use gpui::{Bounds, Pixels, Window};

/// Number of `f32` / `u32` elements in the default compute storage buffer.
pub const COMPUTE_BUFFER_LEN: usize = 256;

const MODEL_EXTENSIONS: &[&str] = &["glb", "gltf", "obj"];

pub fn is_wgsl_path(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("wgsl") || ext.eq_ignore_ascii_case("wesl"))
}

pub fn is_model_path(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| {
            MODEL_EXTENSIONS
                .iter()
                .any(|cand| cand.eq_ignore_ascii_case(ext))
        })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GpuMode {
    Shader,
    Model,
    Compute,
}

impl GpuMode {
    pub fn label(self) -> &'static str {
        match self {
            Self::Shader => "Shader",
            Self::Model => "3D Model",
            Self::Compute => "Compute",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShadingMode {
    Lit,
    Clay,
    Wireframe,
    UvChecker,
    Normals,
    CameraNormals,
}

impl ShadingMode {
    pub const ALL: [Self; 6] = [
        Self::Lit,
        Self::Clay,
        Self::Wireframe,
        Self::UvChecker,
        Self::Normals,
        Self::CameraNormals,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Lit => "Lit PBR",
            Self::Clay => "Clay",
            Self::Wireframe => "Wire",
            Self::UvChecker => "UV",
            Self::Normals => "World N",
            Self::CameraNormals => "Cam N",
        }
    }

    pub fn shader_index(self) -> u32 {
        match self {
            Self::Lit => 0,
            Self::Normals => 1,
            Self::Wireframe => 2,
            Self::Clay => 3,
            Self::UvChecker => 4,
            Self::CameraNormals => 5,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RefBlendMode {
    Ghost,
    Split,
    Diff,
}

impl RefBlendMode {
    pub fn label(self) -> &'static str {
        match self {
            Self::Ghost => "Ghost",
            Self::Split => "Split",
            Self::Diff => "Diff",
        }
    }

    pub fn next(self) -> Self {
        match self {
            Self::Ghost => Self::Split,
            Self::Split => Self::Diff,
            Self::Diff => Self::Ghost,
        }
    }

    pub fn shader_index(self) -> u32 {
        match self {
            Self::Ghost => 0,
            Self::Split => 1,
            Self::Diff => 2,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RefOverlayConfig {
    pub enabled: bool,
    pub opacity: f32,
    pub blend_mode: RefBlendMode,
    pub split_x: f32,
}

impl Default for RefOverlayConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            opacity: 0.45,
            blend_mode: RefBlendMode::Ghost,
            split_x: 0.5,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LightingPreset {
    Studio,
    Outdoor,
    Rim,
    Clay,
}

impl LightingPreset {
    pub const ALL: [Self; 4] = [Self::Studio, Self::Outdoor, Self::Rim, Self::Clay];

    pub fn label(self) -> &'static str {
        match self {
            Self::Studio => "Studio",
            Self::Outdoor => "Outdoor",
            Self::Rim => "Rim",
            Self::Clay => "Clay",
        }
    }

    pub fn shader_index(self) -> u32 {
        match self {
            Self::Studio => 0,
            Self::Outdoor => 1,
            Self::Rim => 2,
            Self::Clay => 3,
        }
    }

    pub fn clear_rgb(self) -> [f64; 3] {
        match self {
            Self::Studio => [0.09, 0.10, 0.13],
            Self::Outdoor => [0.16, 0.21, 0.28],
            Self::Rim => [0.04, 0.04, 0.06],
            Self::Clay => [0.13, 0.13, 0.14],
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CameraPreset {
    ThreeQuarter,
    Front,
    Side,
    Back,
    Top,
}

impl CameraPreset {
    pub const ALL: [Self; 5] = [
        Self::ThreeQuarter,
        Self::Front,
        Self::Side,
        Self::Back,
        Self::Top,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::ThreeQuarter => "3/4",
            Self::Front => "Front",
            Self::Side => "Side",
            Self::Back => "Back",
            Self::Top => "Top",
        }
    }

    pub fn angles(self) -> (f32, f32) {
        match self {
            Self::ThreeQuarter => (0.65, 0.42),
            Self::Front => (0.0, 0.12),
            Self::Side => (std::f32::consts::FRAC_PI_2, 0.12),
            Self::Back => (std::f32::consts::PI, 0.12),
            Self::Top => (0.0, 1.38),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WgslKind {
    Fragment,
    Compute,
}

/// Inspects WGSL source to decide whether it is a `@compute` kernel or a
/// render (`@fragment`) shader.
pub fn detect_wgsl_kind(source: &str) -> WgslKind {
    let has_compute = source.contains("@compute");
    let has_fragment = source.contains("@fragment");
    if has_compute && !has_fragment {
        WgslKind::Compute
    } else {
        WgslKind::Fragment
    }
}

/// Built-in animated spectrum plasma shader shown when opening the GPU
/// Playground directly without a `.wgsl` file open.
pub const DEFAULT_DEMO_SHADER: &str = r#"// VelumCode Native WebGPU (WGSL) Playground
// Uniforms bound at @group(0) @binding(0):
//   u.resolution: vec2<f32>, u.time: f32, u.frame: u32, u.mouse: vec4<f32>

@fragment
fn fs_main(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let res = max(u.resolution, vec2<f32>(1.0, 1.0));
    let uv = (pos.xy - 0.5 * res) / min(res.x, res.y);
    let m = (u.mouse.xy - 0.5 * res) / min(res.x, res.y);
    let t = u.time * 0.85;

    var p = uv;
    if (u.mouse.z > 0.5) {
        p = p - m * 0.35;
    }

    let r = length(p);
    let a = atan2(p.y, p.x);
    let wave = sin(r * 10.0 - t * 2.6 + sin(a * 3.0 + t)) * 0.5 + 0.5;
    let ribbon = smoothstep(0.08, 0.0, abs(p.y + 0.22 * sin(p.x * 4.5 + t * 1.4)) - 0.02);

    // Velum spectrum palette (cyan -> blue -> purple -> coral)
    let c1 = vec3<f32>(0.0, 0.90, 1.0);
    let c2 = vec3<f32>(0.45, 0.68, 0.91);
    let c3 = vec3<f32>(0.78, 0.47, 0.87);
    let c4 = vec3<f32>(1.0, 0.48, 0.27);

    let band = fract(wave * 0.65 + p.x * 0.35 + t * 0.08);
    var col = mix(c1, c2, smoothstep(0.0, 0.33, band));
    col = mix(col, c3, smoothstep(0.33, 0.66, band));
    col = mix(col, c4, smoothstep(0.66, 1.0, band));

    let bg = vec3<f32>(0.09, 0.10, 0.14);
    let glow = exp(-r * 2.2) * (0.45 + 0.55 * wave);
    let final_rgb = mix(bg, col, clamp(glow + ribbon * 0.75, 0.0, 1.0));
    return vec4<f32>(final_rgb, 1.0);
}
"#;

/// Built-in WGSL `@compute` demo kernel over 256 floats.
pub const DEFAULT_COMPUTE_SHADER: &str = r#"// VelumCode Native WebGPU Compute Runner (@compute)
// @group(0) @binding(0): var<storage, read_write> data: array<f32>; (256 floats)
// @group(0) @binding(1): var<uniform> u: ComputeUniforms; (time, dispatch_count, len, pad)

struct ComputeUniforms {
    time: f32,
    dispatch_count: u32,
    len: u32,
    _pad: u32,
};

@group(0) @binding(0) var<storage, read_write> data: array<f32>;
@group(0) @binding(1) var<uniform> u: ComputeUniforms;

@compute @workgroup_size(64)
fn cs_main(@builtin(global_invocation_id) gid: vec3<u32>) {
    let i = gid.x;
    if (i >= u.len) {
        return;
    }
    let x = f32(i) / max(f32(u.len - 1u), 1.0);
    let phase = f32(u.dispatch_count) * 0.65 + u.time * 0.25;
    let harmonic = 0.5 + 0.35 * sin(x * 12.56637 + phase) + 0.15 * cos(x * 31.4159 - phase * 1.7);
    data[i] = clamp(harmonic, 0.0, 1.0);
}
"#;

const FRAGMENT_PREAMBLE: &str = r#"struct Uniforms {
    resolution: vec2<f32>,
    time: f32,
    frame: u32,
    mouse: vec4<f32>,
};

@group(0) @binding(0) var<uniform> u: Uniforms;

@vertex
fn vs_main(@builtin(vertex_index) vi: u32) -> @builtin(position) vec4<f32> {
    var pos = array<vec2<f32>, 3>(
        vec2<f32>(-1.0, -3.0),
        vec2<f32>( 3.0,  1.0),
        vec2<f32>(-1.0,  1.0),
    );
    return vec4<f32>(pos[vi], 0.0, 1.0);
}
"#;

const MODEL_SHADER: &str = r#"struct ModelUniforms {
    mvp: mat4x4<f32>,
    view_mat: mat4x4<f32>,
    camera_pos: vec4<f32>,
    mode_and_pad: vec4<u32>,
};

struct MaterialUniforms {
    base_color: vec4<f32>,
    pbr_params: vec4<f32>,         // x = metallic, y = roughness, z = normal_scale (0=off), w = ao_strength
    emissive_and_alpha: vec4<f32>, // xyz = emissive_factor, w = alpha_cutoff (<0 disables mask discard)
};

@group(0) @binding(0) var<uniform> m: ModelUniforms;

@group(1) @binding(0) var<uniform> mat: MaterialUniforms;
@group(1) @binding(1) var base_color_tex: texture_2d<f32>;
@group(1) @binding(2) var mr_tex: texture_2d<f32>;
@group(1) @binding(3) var normal_tex: texture_2d<f32>;
@group(1) @binding(4) var mat_sampler: sampler;
@group(1) @binding(5) var ao_tex: texture_2d<f32>;
@group(1) @binding(6) var emissive_tex: texture_2d<f32>;

struct VertexIn {
    @location(0) position: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) color: vec4<f32>,
    @location(3) uv: vec2<f32>,
    @location(4) tangent: vec4<f32>,
};

struct VertexOut {
    @builtin(position) clip_pos: vec4<f32>,
    @location(0) world_pos: vec3<f32>,
    @location(1) world_normal: vec3<f32>,
    @location(2) color: vec4<f32>,
    @location(3) uv: vec2<f32>,
    @location(4) world_tangent: vec4<f32>,
};

@vertex
fn vs_model(v: VertexIn) -> VertexOut {
    var out: VertexOut;
    out.clip_pos = m.mvp * vec4<f32>(v.position, 1.0);
    out.world_pos = v.position;
    out.world_normal = normalize(v.normal);
    out.color = v.color;
    out.uv = v.uv;
    out.world_tangent = v.tangent;
    return out;
}

const PI: f32 = 3.14159265;

fn distribution_ggx(ndh: f32, roughness: f32) -> f32 {
    let a = roughness * roughness;
    let a2 = a * a;
    let denom = ndh * ndh * (a2 - 1.0) + 1.0;
    return a2 / max(PI * denom * denom, 0.0001);
}

fn geometry_schlick_ggx(ndv: f32, roughness: f32) -> f32 {
    let r = roughness + 1.0;
    let k = (r * r) / 8.0;
    return ndv / max(ndv * (1.0 - k) + k, 0.0001);
}

fn eval_light(
    n: vec3<f32>,
    v: vec3<f32>,
    l: vec3<f32>,
    radiance: vec3<f32>,
    albedo: vec3<f32>,
    metallic: f32,
    roughness: f32,
) -> vec3<f32> {
    let ndl = max(dot(n, l), 0.0);
    if (ndl <= 0.0) {
        return vec3<f32>(0.0);
    }
    let ndv = max(dot(n, v), 0.001);
    let h = normalize(v + l);
    let ndh = max(dot(n, h), 0.0);
    let hdv = max(dot(h, v), 0.0);

    let f0 = mix(vec3<f32>(0.04), albedo, metallic);
    let fresnel = f0 + (vec3<f32>(1.0) - f0) * pow(clamp(1.0 - hdv, 0.0, 1.0), 5.0);
    let ndf = distribution_ggx(ndh, roughness);
    let geom = geometry_schlick_ggx(ndv, roughness) * geometry_schlick_ggx(ndl, roughness);
    let spec = (ndf * geom * fresnel) / max(4.0 * ndv * ndl, 0.001);
    let kd = (vec3<f32>(1.0) - fresnel) * (1.0 - metallic);
    return (kd * albedo / PI + spec) * radiance * ndl;
}

@fragment
fn fs_model(in: VertexOut) -> @location(0) vec4<f32> {
    let mode = m.mode_and_pad.x;
    let is_wire_overlay = m.mode_and_pad.z;
    if (is_wire_overlay == 1u) {
        return vec4<f32>(0.18, 0.82, 0.98, 0.52);
    }
    if (mode == 2u) {
        return vec4<f32>(0.45, 0.72, 0.96, 1.0);
    }

    var n = normalize(in.world_normal);
    let normal_scale = mat.pbr_params.z;
    if (normal_scale > 0.001) {
        var map_n = textureSample(normal_tex, mat_sampler, in.uv).xyz * 2.0 - vec3<f32>(1.0);
        map_n = normalize(vec3<f32>(map_n.xy * normal_scale, map_n.z));
        let t_raw = in.world_tangent.xyz - n * dot(in.world_tangent.xyz, n);
        let t_len = length(t_raw);
        if (t_len > 0.0001) {
            let t = t_raw / t_len;
            let b = cross(n, t) * in.world_tangent.w;
            n = normalize(t * map_n.x + b * map_n.y + n * map_n.z);
        }
    }

    if (mode == 1u) {
        // World-space normal inspection
        return vec4<f32>(n * 0.5 + vec3<f32>(0.5), 1.0);
    }

    if (mode == 5u) {
        // OpenGL camera/view-space normal map (1:1 comparable with Forge NB3 normals)
        let vn = normalize((m.view_mat * vec4<f32>(n, 0.0)).xyz);
        return vec4<f32>(vn * 0.5 + vec3<f32>(0.5), 1.0);
    }

    if (mode == 4u) {
        // High-contrast UV checker with U/V gradient and out-of-[0,1] warning tint
        let uv_f = fract(in.uv);
        let tile = floor(in.uv * 16.0);
        let chk = (i32(tile.x) + i32(tile.y)) & 1;
        let sub = floor(in.uv * 4.0);
        let major = (i32(sub.x) + i32(sub.y)) & 1;
        let tint = vec3<f32>(uv_f.x * 0.65 + 0.25, uv_f.y * 0.65 + 0.25, 0.55);
        var col = select(tint * 0.42, tint * 0.95, chk == 0);
        if (major == 0) {
            col = mix(col, vec3<f32>(0.92, 0.94, 0.98), 0.14);
        }
        let oob = in.uv.x < -0.001 || in.uv.x > 1.001 || in.uv.y < -0.001 || in.uv.y > 1.001;
        if (oob) {
            col = mix(col, vec3<f32>(1.0, 0.22, 0.35), 0.35);
        }
        return vec4<f32>(col, 1.0);
    }

    let light_preset = m.mode_and_pad.y;
    let tex_albedo = textureSample(base_color_tex, mat_sampler, in.uv);
    let alpha = clamp(tex_albedo.a * mat.base_color.a * in.color.a, 0.0, 1.0);
    let cutoff = mat.emissive_and_alpha.w;
    if (cutoff >= 0.0 && alpha < cutoff) {
        discard;
    }

    var albedo = tex_albedo.rgb * mat.base_color.rgb * in.color.rgb;
    let mr = textureSample(mr_tex, mat_sampler, in.uv);
    var metallic = clamp(mr.b * mat.pbr_params.x, 0.0, 1.0);
    var roughness = clamp(mr.g * mat.pbr_params.y, 0.06, 1.0);
    let ao_raw = textureSample(ao_tex, mat_sampler, in.uv).r;
    let ao = mix(1.0, ao_raw, clamp(mat.pbr_params.w, 0.0, 1.0));
    let emissive = textureSample(emissive_tex, mat_sampler, in.uv).rgb * mat.emissive_and_alpha.xyz;

    if (mode == 3u || light_preset == 3u) {
        // Clay inspection mode: matte neutral gray to highlight silhouette, bevels & seams
        albedo = vec3<f32>(0.74, 0.72, 0.70);
        metallic = 0.0;
        roughness = 0.78;
    }

    let v = normalize(m.camera_pos.xyz - in.world_pos);
    var key_dir = normalize(vec3<f32>(0.55, 0.80, 0.45));
    var fill_dir = normalize(vec3<f32>(-0.65, 0.40, 0.55));
    var rim_dir = normalize(vec3<f32>(-0.45, 0.55, -0.75));
    var key_rad = vec3<f32>(2.4, 2.35, 2.25);
    var fill_rad = vec3<f32>(0.85, 0.95, 1.15);
    var rim_rad = vec3<f32>(0.95, 0.80, 1.15);
    var sky = vec3<f32>(0.26, 0.30, 0.38);
    var ground = vec3<f32>(0.10, 0.11, 0.14);

    if (light_preset == 1u) {
        key_dir = normalize(vec3<f32>(0.62, 0.92, 0.35));
        fill_dir = normalize(vec3<f32>(-0.55, 0.65, -0.40));
        rim_dir = normalize(vec3<f32>(0.20, 0.30, -0.90));
        key_rad = vec3<f32>(3.1, 2.95, 2.65);
        fill_rad = vec3<f32>(0.95, 1.18, 1.55);
        rim_rad = vec3<f32>(0.65, 0.75, 0.95);
        sky = vec3<f32>(0.38, 0.48, 0.65);
        ground = vec3<f32>(0.16, 0.15, 0.13);
    } else if (light_preset == 2u) {
        key_dir = normalize(vec3<f32>(0.45, 0.60, 0.65));
        fill_dir = normalize(vec3<f32>(-0.75, 0.25, 0.25));
        rim_dir = normalize(vec3<f32>(-0.50, 0.65, -0.82));
        key_rad = vec3<f32>(2.2, 2.05, 1.95);
        fill_rad = vec3<f32>(0.32, 0.42, 0.65);
        rim_rad = vec3<f32>(1.65, 1.95, 2.85);
        sky = vec3<f32>(0.11, 0.13, 0.20);
        ground = vec3<f32>(0.04, 0.04, 0.06);
    }

    var color = vec3<f32>(0.0);
    color += eval_light(n, v, key_dir, key_rad, albedo, metallic, roughness);
    color += eval_light(n, v, fill_dir, fill_rad, albedo, metallic, roughness);
    color += eval_light(n, v, rim_dir, rim_rad, albedo, metallic, roughness);

    // Hemisphere IBL ambient (AO-modulated) + specular reflection tint
    let hemi = mix(ground, sky, n.y * 0.5 + 0.5);
    let r_vec = reflect(-v, n);
    let env_spec = mix(ground, sky * 1.4, r_vec.y * 0.5 + 0.5) * (1.0 - roughness * 0.75);
    let f0 = mix(vec3<f32>(0.04), albedo, metallic);
    color += (albedo * (1.0 - metallic) * hemi + f0 * env_spec * 0.65) * ao;
    if (mode != 3u && light_preset != 3u) {
        color += emissive;
    }

    // ACES-inspired filmic curve
    let mapped = (color * (2.51 * color + 0.03)) / (color * (2.43 * color + 0.59) + 0.14);
    let out_alpha = select(alpha, 1.0, mode == 3u || light_preset == 3u);
    return vec4<f32>(clamp(mapped, vec3<f32>(0.0), vec3<f32>(1.0)), out_alpha);
}
"#;

const REF_OVERLAY_SHADER: &str = r#"struct RefOverlayUniforms {
    params: vec4<f32>,       // x = opacity, y = split_x, z = viewport_aspect, w = image_aspect
    mode_and_pad: vec4<u32>, // x = 0 Ghost, 1 Split, 2 Diff
};

@group(0) @binding(0) var<uniform> u: RefOverlayUniforms;
@group(0) @binding(1) var ref_tex: texture_2d<f32>;
@group(0) @binding(2) var ref_sampler: sampler;

struct VsOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

@vertex
fn vs_ref(@builtin(vertex_index) vi: u32) -> VsOut {
    var pts = array<vec2<f32>, 3>(
        vec2<f32>(-1.0, -3.0),
        vec2<f32>( 3.0,  1.0),
        vec2<f32>(-1.0,  1.0),
    );
    let p = pts[vi];
    var out: VsOut;
    out.pos = vec4<f32>(p, 0.0, 1.0);
    out.uv = vec2<f32>(p.x * 0.5 + 0.5, 0.5 - p.y * 0.5);
    return out;
}

@fragment
fn fs_ref(in: VsOut) -> @location(0) vec4<f32> {
    let vp_aspect = max(u.params.z, 0.05);
    let img_aspect = max(u.params.w, 0.05);
    var suv = in.uv - vec2<f32>(0.5, 0.5);
    if (vp_aspect > img_aspect) {
        suv.x *= vp_aspect / img_aspect;
    } else {
        suv.y *= img_aspect / vp_aspect;
    }
    suv += vec2<f32>(0.5, 0.5);
    if (suv.x < 0.0 || suv.x > 1.0 || suv.y < 0.0 || suv.y > 1.0) {
        return vec4<f32>(0.0, 0.0, 0.0, 0.0);
    }

    let sample = textureSample(ref_tex, ref_sampler, suv);
    let opacity = clamp(u.params.x, 0.0, 1.0);
    let mode = u.mode_and_pad.x;
    if (mode == 1u) {
        let split_x = clamp(u.params.y, 0.05, 0.95);
        if (abs(in.uv.x - split_x) < 0.0025) {
            return vec4<f32>(0.25, 0.85, 1.0, 0.95);
        }
        if (in.uv.x < split_x) {
            return vec4<f32>(0.0, 0.0, 0.0, 0.0);
        }
        return vec4<f32>(sample.rgb, sample.a);
    }
    if (mode == 2u) {
        let luma = dot(sample.rgb, vec3<f32>(0.299, 0.587, 0.114));
        let tinted = vec3<f32>(min(1.0, luma * 1.25), luma * 0.25, luma * 0.35);
        return vec4<f32>(tinted, sample.a * opacity);
    }
    return vec4<f32>(sample.rgb, sample.a * opacity);
}
"#;

const GRID_SHADER: &str = r#"struct ModelUniforms {
    mvp: mat4x4<f32>,
    view_mat: mat4x4<f32>,
    camera_pos: vec4<f32>,
    mode_and_pad: vec4<u32>,
};

@group(0) @binding(0) var<uniform> m: ModelUniforms;

struct GridIn {
    @location(0) position: vec3<f32>,
    @location(1) color: vec4<f32>,
};

struct GridOut {
    @builtin(position) clip_pos: vec4<f32>,
    @location(0) color: vec4<f32>,
};

@vertex
fn vs_grid(v: GridIn) -> GridOut {
    var out: GridOut;
    out.clip_pos = m.mvp * vec4<f32>(v.position, 1.0);
    out.color = v.color;
    return out;
}

@fragment
fn fs_grid(in: GridOut) -> @location(0) vec4<f32> {
    return in.color;
}
"#;

const COMPUTE_VIS_SHADER: &str = r#"struct VisUniforms {
    resolution: vec2<f32>,
    len: u32,
    _pad: u32,
};

@group(0) @binding(0) var<storage, read> data: array<f32>;
@group(0) @binding(1) var<uniform> v: VisUniforms;

@vertex
fn vs_vis(@builtin(vertex_index) vi: u32) -> @builtin(position) vec4<f32> {
    var pos = array<vec2<f32>, 3>(
        vec2<f32>(-1.0, -3.0),
        vec2<f32>( 3.0,  1.0),
        vec2<f32>(-1.0,  1.0),
    );
    return vec4<f32>(pos[vi], 0.0, 1.0);
}

@fragment
fn fs_vis(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let res = max(v.resolution, vec2<f32>(1.0, 1.0));
    let uv = pos.xy / res;
    let y = 1.0 - uv.y;
    let n = max(v.len, 1u);
    let idx = min(u32(uv.x * f32(n)), n - 1u);
    let raw = data[idx];
    let val = clamp(raw, 0.0, 1.0);

    let bg = vec3<f32>(0.10, 0.11, 0.15);
    let grid = select(0.0, 0.06, fract(y * 8.0) < 0.02 || fract(uv.x * 16.0) < 0.015);
    let bar_mask = smoothstep(val + 0.008, val - 0.004, y);
    let top_line = smoothstep(0.014, 0.0, abs(y - val));

    let c_low = vec3<f32>(0.24, 0.56, 0.90);
    let c_mid = vec3<f32>(0.68, 0.47, 0.87);
    let c_hi  = vec3<f32>(0.0, 0.90, 0.78);
    var bar_col = mix(c_low, c_mid, smoothstep(0.0, 0.6, val));
    bar_col = mix(bar_col, c_hi, smoothstep(0.6, 1.0, val));

    var col = bg + vec3<f32>(grid);
    col = mix(col, bar_col * (0.45 + 0.55 * (y / max(val, 0.001))), bar_mask * 0.85);
    col = mix(col, vec3<f32>(0.95, 0.98, 1.0), top_line * 0.9);
    return vec4<f32>(col, 1.0);
}
"#;

/// Wraps fragment-only WGSL snippets with our standard `Uniforms` struct and
/// full-screen triangle vertex entry point. Full shaders that already define
/// `@vertex` are returned unchanged.
pub fn prepare_fragment_wgsl(user_source: &str) -> (String, String, String) {
    let vs_entry = find_entry_point(user_source, "@vertex").unwrap_or_else(|| "vs_main".to_owned());
    let fs_entry =
        find_entry_point(user_source, "@fragment").unwrap_or_else(|| "fs_main".to_owned());

    if user_source.contains("@vertex") {
        return (user_source.to_owned(), vs_entry, fs_entry);
    }

    let mut combined = String::with_capacity(FRAGMENT_PREAMBLE.len() + user_source.len() + 2);
    if !user_source.contains("struct Uniforms") {
        combined.push_str(FRAGMENT_PREAMBLE);
        combined.push('\n');
    } else {
        combined.push_str(
            "@vertex\nfn vs_main(@builtin(vertex_index) vi: u32) -> @builtin(position) vec4<f32> {\n    var pos = array<vec2<f32>, 3>(vec2<f32>(-1.0, -3.0), vec2<f32>(3.0, 1.0), vec2<f32>(-1.0, 1.0));\n    return vec4<f32>(pos[vi], 0.0, 1.0);\n}\n",
        );
    }
    combined.push_str(user_source);
    (combined, "vs_main".to_owned(), fs_entry)
}

/// Extracts the function name immediately following `@vertex`, `@fragment`, or `@compute`.
pub fn find_entry_point(source: &str, attr: &str) -> Option<String> {
    let idx = source.find(attr)?;
    let rest = &source[idx + attr.len()..];
    let fn_idx = rest.find("fn ")?;
    let after_fn = rest[fn_idx + 3..].trim_start();
    let name: String = after_fn
        .chars()
        .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
        .collect();
    if name.is_empty() {
        None
    } else {
        Some(name)
    }
}

/// Rounds a row byte size up to WebGPU's `COPY_BYTES_PER_ROW_ALIGNMENT` (256 bytes).
pub fn align_to_256(bytes: u32) -> u32 {
    let align = wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
    bytes.div_ceil(align) * align
}

/// Unpacks tightly packed RGBA8 pixels from a 256-byte-aligned GPU readback buffer.
pub fn strip_row_padding(padded: &[u8], width: u32, height: u32, padded_bpr: u32) -> Vec<u8> {
    let unpadded_bpr = (width * 4) as usize;
    let stride = padded_bpr as usize;
    let mut out = Vec::with_capacity(unpadded_bpr * height as usize);
    for row in 0..height as usize {
        let start = row * stride;
        let end = start + unpadded_bpr;
        if end <= padded.len() {
            out.extend_from_slice(&padded[start..end]);
        }
    }
    out
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct ShaderUniforms {
    resolution: [f32; 2],
    time: f32,
    frame: u32,
    mouse: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct ComputeUniforms {
    time: f32,
    dispatch_count: u32,
    len: u32,
    _pad: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct VisUniforms {
    resolution: [f32; 2],
    len: u32,
    _pad: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct ModelUniforms {
    mvp: [[f32; 4]; 4],
    view_mat: [[f32; 4]; 4],
    camera_pos: [f32; 4],
    mode_and_pad: [u32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct MaterialUniforms {
    base_color: [f32; 4],
    pbr_params: [f32; 4],
    emissive_and_alpha: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct RefOverlayUniforms {
    params: [f32; 4],
    mode_and_pad: [u32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
pub struct ModelVertex {
    pub position: [f32; 3],
    pub normal: [f32; 3],
    pub color: [f32; 4],
    pub uv: [f32; 2],
    pub tangent: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct GridVertex {
    position: [f32; 3],
    color: [f32; 4],
}

#[derive(Clone, Debug)]
pub struct LoadedTexture {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

#[derive(Clone, Debug)]
pub struct LoadedMaterial {
    pub base_color_factor: [f32; 4],
    pub metallic_factor: f32,
    pub roughness_factor: f32,
    pub normal_scale: f32,
    pub ao_strength: f32,
    pub emissive_factor: [f32; 3],
    pub alpha_cutoff: f32,
    pub alpha_blend: bool,
    pub base_color_tex: Option<LoadedTexture>,
    pub mr_tex: Option<LoadedTexture>,
    pub normal_tex: Option<LoadedTexture>,
    pub ao_tex: Option<LoadedTexture>,
    pub emissive_tex: Option<LoadedTexture>,
}

impl Default for LoadedMaterial {
    fn default() -> Self {
        Self {
            base_color_factor: [1.0, 1.0, 1.0, 1.0],
            metallic_factor: 0.0,
            roughness_factor: 0.55,
            normal_scale: 1.0,
            ao_strength: 1.0,
            emissive_factor: [0.0, 0.0, 0.0],
            alpha_cutoff: -1.0,
            alpha_blend: false,
            base_color_tex: None,
            mr_tex: None,
            normal_tex: None,
            ao_tex: None,
            emissive_tex: None,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct ModelDrawBatch {
    pub index_start: u32,
    pub index_count: u32,
    pub material_index: usize,
}

#[derive(Clone, Debug)]
pub struct ModelStats {
    pub name: String,
    pub vertices: usize,
    pub triangles: usize,
    pub submeshes: usize,
    pub textures: usize,
    pub bbox_min: [f32; 3],
    pub bbox_max: [f32; 3],
}

impl ModelStats {
    pub fn dimensions(&self) -> [f32; 3] {
        [
            self.bbox_max[0] - self.bbox_min[0],
            self.bbox_max[1] - self.bbox_min[1],
            self.bbox_max[2] - self.bbox_min[2],
        ]
    }

    pub fn summary_line(&self) -> String {
        let d = self.dimensions();
        let tex = if self.textures > 0 {
            format!(" · {} tex", self.textures)
        } else {
            String::new()
        };
        format!(
            "{} · {} tris · {} verts · {} mesh{}{tex} · {:.2}×{:.2}×{:.2} m",
            self.name,
            format_count(self.triangles),
            format_count(self.vertices),
            self.submeshes,
            if self.submeshes == 1 { "" } else { "es" },
            d[0],
            d[1],
            d[2]
        )
    }
}

fn format_count(n: usize) -> String {
    if n >= 1_000_000 {
        format!("{:.2}M", n as f64 / 1_000_000.0)
    } else if n >= 10_000 {
        format!("{:.1}k", n as f64 / 1_000.0)
    } else {
        n.to_string()
    }
}

#[derive(Clone, Debug)]
pub struct LoadedModel {
    pub vertices: Vec<ModelVertex>,
    pub indices: Vec<u32>,
    pub wire_indices: Vec<u32>,
    pub batches: Vec<ModelDrawBatch>,
    pub materials: Vec<LoadedMaterial>,
    pub stats: ModelStats,
    pub center: [f32; 3],
    pub radius: f32,
}

/// Builds a line-list index buffer from triangle indices so wireframe
/// rendering works on every GPU without `POLYGON_MODE_LINE`.
pub fn build_wireframe_indices(tri_indices: &[u32]) -> Vec<u32> {
    let mut out = Vec::with_capacity(tri_indices.len() * 2);
    for &[a, b, c] in tri_indices.as_chunks::<3>().0 {
        out.extend_from_slice(&[a, b, b, c, c, a]);
    }
    out
}

/// Loads a `.glb`, `.gltf`, or `.obj` 3D mesh from disk into GPU-ready vertex,
/// index, multi-material batch, and PBR texture buffers.
pub fn load_3d_model(path: &Path) -> Result<LoadedModel, String> {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("Model")
        .to_owned();

    let (vertices, indices, batches, materials) = match ext.as_str() {
        "glb" | "gltf" => load_gltf_mesh(path)?,
        "obj" => load_obj_mesh(path)?,
        _ => {
            return Err(format!(
                "Unsupported 3D model format '.{ext}'. Supported: .glb, .gltf, .obj"
            ))
        }
    };

    if vertices.is_empty() || indices.len() < 3 {
        return Err("3D model contains no renderable triangle geometry.".into());
    }

    let mut min_v = [f32::INFINITY; 3];
    let mut max_v = [f32::NEG_INFINITY; 3];
    for v in &vertices {
        for i in 0..3 {
            min_v[i] = min_v[i].min(v.position[i]);
            max_v[i] = max_v[i].max(v.position[i]);
        }
    }
    let center = [
        (min_v[0] + max_v[0]) * 0.5,
        (min_v[1] + max_v[1]) * 0.5,
        (min_v[2] + max_v[2]) * 0.5,
    ];
    let mut radius_sq: f32 = 0.0;
    for v in &vertices {
        let dx = v.position[0] - center[0];
        let dy = v.position[1] - center[1];
        let dz = v.position[2] - center[2];
        radius_sq = radius_sq.max(dx * dx + dy * dy + dz * dz);
    }
    let radius = radius_sq.sqrt().max(0.05);
    let wire_indices = build_wireframe_indices(&indices);
    let textures = materials
        .iter()
        .map(|m| {
            usize::from(m.base_color_tex.is_some())
                + usize::from(m.mr_tex.is_some())
                + usize::from(m.normal_tex.is_some())
                + usize::from(m.ao_tex.is_some())
                + usize::from(m.emissive_tex.is_some())
        })
        .sum();
    let stats = ModelStats {
        name,
        vertices: vertices.len(),
        triangles: indices.len() / 3,
        submeshes: batches.len().max(1),
        textures,
        bbox_min: min_v,
        bbox_max: max_v,
    };

    Ok(LoadedModel {
        vertices,
        indices,
        wire_indices,
        batches,
        materials,
        stats,
        center,
        radius,
    })
}

fn gltf_image_to_rgba(img: &gltf::image::Data) -> LoadedTexture {
    let width = img.width.max(1);
    let height = img.height.max(1);
    let pixel_count = (width as usize).saturating_mul(height as usize);
    let mut rgba = Vec::with_capacity(pixel_count.saturating_mul(4));
    match img.format {
        gltf::image::Format::R8G8B8A8 => rgba.extend_from_slice(&img.pixels),
        gltf::image::Format::R8G8B8 => {
            for &[r, g, b] in img.pixels.as_chunks::<3>().0 {
                rgba.extend_from_slice(&[r, g, b, 255]);
            }
        }
        gltf::image::Format::R8G8 => {
            for &[r, g] in img.pixels.as_chunks::<2>().0 {
                rgba.extend_from_slice(&[r, g, 0, 255]);
            }
        }
        gltf::image::Format::R8 => {
            for &r in &img.pixels {
                rgba.extend_from_slice(&[r, r, r, 255]);
            }
        }
        gltf::image::Format::R16G16B16A16 => {
            for c in img.pixels.as_chunks::<8>().0 {
                rgba.extend_from_slice(&[c[1], c[3], c[5], c[7]]);
            }
        }
        gltf::image::Format::R16G16B16 => {
            for c in img.pixels.as_chunks::<6>().0 {
                rgba.extend_from_slice(&[c[1], c[3], c[5], 255]);
            }
        }
        gltf::image::Format::R16G16 => {
            for c in img.pixels.as_chunks::<4>().0 {
                rgba.extend_from_slice(&[c[1], c[3], 0, 255]);
            }
        }
        gltf::image::Format::R16 => {
            for c in img.pixels.as_chunks::<2>().0 {
                rgba.extend_from_slice(&[c[1], c[1], c[1], 255]);
            }
        }
        gltf::image::Format::R32G32B32FLOAT => {
            for c in img.pixels.as_chunks::<12>().0 {
                let r = f32::from_le_bytes([c[0], c[1], c[2], c[3]]).clamp(0.0, 1.0);
                let g = f32::from_le_bytes([c[4], c[5], c[6], c[7]]).clamp(0.0, 1.0);
                let b = f32::from_le_bytes([c[8], c[9], c[10], c[11]]).clamp(0.0, 1.0);
                rgba.extend_from_slice(&[
                    (r * 255.0) as u8,
                    (g * 255.0) as u8,
                    (b * 255.0) as u8,
                    255,
                ]);
            }
        }
        gltf::image::Format::R32G32B32A32FLOAT => {
            for c in img.pixels.as_chunks::<16>().0 {
                let r = f32::from_le_bytes([c[0], c[1], c[2], c[3]]).clamp(0.0, 1.0);
                let g = f32::from_le_bytes([c[4], c[5], c[6], c[7]]).clamp(0.0, 1.0);
                let b = f32::from_le_bytes([c[8], c[9], c[10], c[11]]).clamp(0.0, 1.0);
                let a = f32::from_le_bytes([c[12], c[13], c[14], c[15]]).clamp(0.0, 1.0);
                rgba.extend_from_slice(&[
                    (r * 255.0) as u8,
                    (g * 255.0) as u8,
                    (b * 255.0) as u8,
                    (a * 255.0) as u8,
                ]);
            }
        }
    }
    if rgba.len() < pixel_count * 4 {
        rgba.resize(pixel_count * 4, 255);
    }
    LoadedTexture {
        width,
        height,
        rgba,
    }
}

type MeshLoadTuple = (
    Vec<ModelVertex>,
    Vec<u32>,
    Vec<ModelDrawBatch>,
    Vec<LoadedMaterial>,
);

fn load_gltf_mesh(path: &Path) -> Result<MeshLoadTuple, String> {
    let (doc, buffers, images) =
        gltf::import(path).map_err(|e| format!("Failed to parse glTF/GLB: {e}"))?;

    let decoded_images: Vec<LoadedTexture> = images.iter().map(gltf_image_to_rgba).collect();
    let mut materials: Vec<LoadedMaterial> = doc
        .materials()
        .map(|mat| {
            let pbr = mat.pbr_metallic_roughness();
            let base_color_tex = pbr
                .base_color_texture()
                .and_then(|info| decoded_images.get(info.texture().source().index()).cloned());
            let mr_tex = pbr
                .metallic_roughness_texture()
                .and_then(|info| decoded_images.get(info.texture().source().index()).cloned());
            let normal_info = mat.normal_texture();
            let normal_scale = normal_info.as_ref().map(|i| i.scale()).unwrap_or(1.0);
            let normal_tex = normal_info
                .and_then(|info| decoded_images.get(info.texture().source().index()).cloned());
            let ao_info = mat.occlusion_texture();
            let ao_strength = ao_info.as_ref().map(|i| i.strength()).unwrap_or(1.0);
            let ao_tex = ao_info
                .and_then(|info| decoded_images.get(info.texture().source().index()).cloned());
            let emissive_tex = mat
                .emissive_texture()
                .and_then(|info| decoded_images.get(info.texture().source().index()).cloned());
            let emissive_factor = mat.emissive_factor();
            let (alpha_cutoff, alpha_blend) = match mat.alpha_mode() {
                gltf::material::AlphaMode::Opaque => (-1.0, false),
                gltf::material::AlphaMode::Mask => (mat.alpha_cutoff().unwrap_or(0.5), false),
                gltf::material::AlphaMode::Blend => (-1.0, true),
            };
            LoadedMaterial {
                base_color_factor: pbr.base_color_factor(),
                metallic_factor: pbr.metallic_factor(),
                roughness_factor: pbr.roughness_factor(),
                normal_scale,
                ao_strength,
                emissive_factor,
                alpha_cutoff,
                alpha_blend,
                base_color_tex,
                mr_tex,
                normal_tex,
                ao_tex,
                emissive_tex,
            }
        })
        .collect();
    let default_mat_index = materials.len();
    materials.push(LoadedMaterial::default());

    let mut vertices = Vec::new();
    let mut indices = Vec::new();
    let mut batches = Vec::new();

    let identity = mat4_identity();
    let mut visited_scene = false;
    for scene in doc.scenes() {
        visited_scene = true;
        for node in scene.nodes() {
            collect_gltf_node(
                &node,
                &identity,
                &buffers,
                default_mat_index,
                &mut vertices,
                &mut indices,
                &mut batches,
            );
        }
    }
    if !visited_scene {
        for mesh in doc.meshes() {
            collect_gltf_mesh(
                &mesh,
                &identity,
                &buffers,
                default_mat_index,
                &mut vertices,
                &mut indices,
                &mut batches,
            );
        }
    }

    Ok((vertices, indices, batches, materials))
}

fn collect_gltf_node(
    node: &gltf::Node,
    parent: &[[f32; 4]; 4],
    buffers: &[gltf::buffer::Data],
    default_mat_index: usize,
    vertices: &mut Vec<ModelVertex>,
    indices: &mut Vec<u32>,
    batches: &mut Vec<ModelDrawBatch>,
) {
    let local = node.transform().matrix();
    let world = mat4_mul(parent, &local);
    if let Some(mesh) = node.mesh() {
        collect_gltf_mesh(
            &mesh,
            &world,
            buffers,
            default_mat_index,
            vertices,
            indices,
            batches,
        );
    }
    for child in node.children() {
        collect_gltf_node(
            &child,
            &world,
            buffers,
            default_mat_index,
            vertices,
            indices,
            batches,
        );
    }
}

fn collect_gltf_mesh(
    mesh: &gltf::Mesh,
    world: &[[f32; 4]; 4],
    buffers: &[gltf::buffer::Data],
    default_mat_index: usize,
    vertices: &mut Vec<ModelVertex>,
    indices: &mut Vec<u32>,
    batches: &mut Vec<ModelDrawBatch>,
) {
    for prim in mesh.primitives() {
        if prim.mode() != gltf::mesh::Mode::Triangles {
            continue;
        }
        let reader = prim.reader(|buf| buffers.get(buf.index()).map(|b| &b.0[..]));
        let Some(pos_iter) = reader.read_positions() else {
            continue;
        };
        let positions: Vec<[f32; 3]> = pos_iter.map(|p| transform_point(world, p)).collect();
        if positions.is_empty() {
            continue;
        }
        let prim_indices: Vec<u32> = match reader.read_indices() {
            Some(read) => read.into_u32().collect(),
            None => (0..positions.len() as u32).collect(),
        };
        let normals: Vec<[f32; 3]> = match reader.read_normals() {
            Some(n_iter) => n_iter.map(|n| transform_normal(world, n)).collect(),
            None => compute_smooth_normals(&positions, &prim_indices),
        };
        let uvs: Vec<[f32; 2]> = match reader.read_tex_coords(0) {
            Some(tc) => tc.into_f32().collect(),
            None => vec![[0.0, 0.0]; positions.len()],
        };
        let tangents: Vec<[f32; 4]> = match reader.read_tangents() {
            Some(t_iter) => t_iter
                .map(|t| {
                    let wt = transform_normal(world, [t[0], t[1], t[2]]);
                    [wt[0], wt[1], wt[2], t[3]]
                })
                .collect(),
            None => compute_tangents(&positions, &normals, &uvs, &prim_indices),
        };
        let vert_colors: Option<Vec<[f32; 4]>> =
            reader.read_colors(0).map(|c| c.into_rgba_f32().collect());

        let material_index = prim.material().index().unwrap_or(default_mat_index);
        let base_vertex = vertices.len() as u32;
        for (i, &pos) in positions.iter().enumerate() {
            let normal = normals.get(i).copied().unwrap_or([0.0, 1.0, 0.0]);
            let color = vert_colors
                .as_ref()
                .and_then(|vc| vc.get(i).copied())
                .unwrap_or([1.0, 1.0, 1.0, 1.0]);
            let uv = uvs.get(i).copied().unwrap_or([0.0, 0.0]);
            let tangent = tangents
                .get(i)
                .copied()
                .unwrap_or_else(|| fallback_tangent(normal));
            vertices.push(ModelVertex {
                position: pos,
                normal,
                color,
                uv,
                tangent,
            });
        }
        let index_start = indices.len() as u32;
        for idx in prim_indices {
            if (idx as usize) < positions.len() {
                indices.push(base_vertex + idx);
            }
        }
        let index_count = (indices.len() as u32).saturating_sub(index_start);
        if index_count >= 3 {
            batches.push(ModelDrawBatch {
                index_start,
                index_count,
                material_index,
            });
        }
    }
}

/// Loads a reference image file from disk for the native `wgpu` Ghost/Split/Diff overlay.
pub fn load_reference_image(path: &Path) -> Option<LoadedTexture> {
    load_image_file_rgba(path)
}

/// Auto-discovers a sibling Forge reference image (`references/*.png|jpg|webp`) for a model file.
pub fn discover_sibling_reference(model_path: &Path) -> Option<PathBuf> {
    let mut dirs = Vec::new();
    if let Some(p) = model_path.parent() {
        dirs.push(p.join("references"));
        if let Some(gp) = p.parent() {
            dirs.push(gp.join("references"));
        }
    }
    for dir in dirs {
        let Ok(rd) = std::fs::read_dir(&dir) else {
            continue;
        };
        let mut cands: Vec<PathBuf> = rd
            .flatten()
            .map(|e| e.path())
            .filter(|p| {
                p.is_file()
                    && p.extension().and_then(|e| e.to_str()).is_some_and(|ext| {
                        matches!(
                            ext.to_ascii_lowercase().as_str(),
                            "png" | "jpg" | "jpeg" | "webp"
                        )
                    })
                    && p.file_stem().and_then(|s| s.to_str()).is_some_and(|stem| {
                        !stem.starts_with("grid_")
                            && !stem.starts_with("annotated_")
                            && !stem.starts_with("crop_")
                            && !stem.ends_with("_normal_nb")
                            && !stem.ends_with("_depth")
                    })
            })
            .collect();
        cands.sort();
        if let Some(first) = cands.into_iter().next() {
            return Some(first);
        }
    }
    None
}

fn load_image_file_rgba(path: &Path) -> Option<LoadedTexture> {
    let img = image::open(path).ok()?.to_rgba8();
    let (width, height) = img.dimensions();
    Some(LoadedTexture {
        width: width.max(1),
        height: height.max(1),
        rgba: img.into_raw(),
    })
}

fn load_obj_mesh(path: &Path) -> Result<MeshLoadTuple, String> {
    let (models, materials_res) = tobj::load_obj(path, &tobj::GPU_LOAD_OPTIONS)
        .map_err(|e| format!("Failed to parse OBJ: {e}"))?;
    let raw_materials = materials_res.unwrap_or_default();
    let base_dir = path.parent().unwrap_or_else(|| Path::new("."));

    let mut materials: Vec<LoadedMaterial> = raw_materials
        .iter()
        .map(|mat| {
            let diffuse = mat
                .diffuse
                .map(|d| [d[0], d[1], d[2], 1.0])
                .unwrap_or([0.80, 0.83, 0.88, 1.0]);
            let base_color_tex = mat
                .diffuse_texture
                .as_deref()
                .filter(|s| !s.is_empty())
                .and_then(|rel| load_image_file_rgba(&base_dir.join(rel)));
            LoadedMaterial {
                base_color_factor: diffuse,
                metallic_factor: 0.05,
                roughness_factor: 0.55,
                base_color_tex,
                ..Default::default()
            }
        })
        .collect();
    let default_mat_index = materials.len();
    materials.push(LoadedMaterial {
        base_color_factor: [0.76, 0.80, 0.86, 1.0],
        ..Default::default()
    });

    let mut vertices = Vec::new();
    let mut indices = Vec::new();
    let mut batches = Vec::new();

    for model in models {
        let mesh = model.mesh;
        if mesh.positions.len() < 9 || mesh.indices.len() < 3 {
            continue;
        }
        let positions: Vec<[f32; 3]> = mesh.positions.as_chunks::<3>().0.to_vec();
        let normals: Vec<[f32; 3]> = if mesh.normals.len() == mesh.positions.len() {
            mesh.normals
                .as_chunks::<3>()
                .0
                .iter()
                .map(|&c| normalize3(c))
                .collect()
        } else {
            compute_smooth_normals(&positions, &mesh.indices)
        };
        let uvs: Vec<[f32; 2]> = if mesh.texcoords.len() == positions.len() * 2 {
            mesh.texcoords
                .as_chunks::<2>()
                .0
                .iter()
                .map(|&[u, v]| [u, 1.0 - v])
                .collect()
        } else {
            vec![[0.0, 0.0]; positions.len()]
        };

        let tangents = compute_tangents(&positions, &normals, &uvs, &mesh.indices);
        let material_index = mesh
            .material_id
            .filter(|&id| id < materials.len())
            .unwrap_or(default_mat_index);
        let base_vertex = vertices.len() as u32;
        for (i, &pos) in positions.iter().enumerate() {
            let normal = normals.get(i).copied().unwrap_or([0.0, 1.0, 0.0]);
            vertices.push(ModelVertex {
                position: pos,
                normal,
                color: [1.0, 1.0, 1.0, 1.0],
                uv: uvs.get(i).copied().unwrap_or([0.0, 0.0]),
                tangent: tangents
                    .get(i)
                    .copied()
                    .unwrap_or_else(|| fallback_tangent(normal)),
            });
        }
        let index_start = indices.len() as u32;
        for idx in mesh.indices {
            if (idx as usize) < positions.len() {
                indices.push(base_vertex + idx);
            }
        }
        let index_count = (indices.len() as u32).saturating_sub(index_start);
        if index_count >= 3 {
            batches.push(ModelDrawBatch {
                index_start,
                index_count,
                material_index,
            });
        }
    }

    Ok((vertices, indices, batches, materials))
}

fn fallback_tangent(normal: [f32; 3]) -> [f32; 4] {
    let ref_up = if normal[1].abs() < 0.99 {
        [0.0, 1.0, 0.0]
    } else {
        [1.0, 0.0, 0.0]
    };
    let t = normalize3(cross3(ref_up, normal));
    [t[0], t[1], t[2], 1.0]
}

fn compute_smooth_normals(positions: &[[f32; 3]], indices: &[u32]) -> Vec<[f32; 3]> {
    let mut accum = vec![[0.0f32; 3]; positions.len()];
    for &[ta, tb, tc] in indices.as_chunks::<3>().0 {
        let (ia, ib, ic) = (ta as usize, tb as usize, tc as usize);
        if ia >= positions.len() || ib >= positions.len() || ic >= positions.len() {
            continue;
        }
        let a = positions[ia];
        let b = positions[ib];
        let c = positions[ic];
        let ab = [b[0] - a[0], b[1] - a[1], b[2] - a[2]];
        let ac = [c[0] - a[0], c[1] - a[1], c[2] - a[2]];
        let n = cross3(ab, ac);
        for &idx in &[ia, ib, ic] {
            accum[idx][0] += n[0];
            accum[idx][1] += n[1];
            accum[idx][2] += n[2];
        }
    }
    accum.into_iter().map(normalize3).collect()
}

/// Computes per-vertex UV-space tangents + bitangent handedness (Lengyel's method)
/// so GLB/OBJ meshes without explicit `TANGENT` attributes render normal maps accurately.
pub fn compute_tangents(
    positions: &[[f32; 3]],
    normals: &[[f32; 3]],
    uvs: &[[f32; 2]],
    indices: &[u32],
) -> Vec<[f32; 4]> {
    let n = positions.len();
    let mut tan1 = vec![[0.0f32; 3]; n];
    let mut tan2 = vec![[0.0f32; 3]; n];

    for tri in indices.as_chunks::<3>().0 {
        let (i0, i1, i2) = (tri[0] as usize, tri[1] as usize, tri[2] as usize);
        if i0 >= n || i1 >= n || i2 >= n {
            continue;
        }
        let p0 = positions[i0];
        let p1 = positions[i1];
        let p2 = positions[i2];
        let uv0 = uvs.get(i0).copied().unwrap_or([0.0, 0.0]);
        let uv1 = uvs.get(i1).copied().unwrap_or([0.0, 0.0]);
        let uv2 = uvs.get(i2).copied().unwrap_or([0.0, 0.0]);

        let e1 = [p1[0] - p0[0], p1[1] - p0[1], p1[2] - p0[2]];
        let e2 = [p2[0] - p0[0], p2[1] - p0[1], p2[2] - p0[2]];
        let du1 = uv1[0] - uv0[0];
        let dv1 = uv1[1] - uv0[1];
        let du2 = uv2[0] - uv0[0];
        let dv2 = uv2[1] - uv0[1];
        let det = du1 * dv2 - du2 * dv1;
        if det.abs() < 1e-8 {
            continue;
        }
        let r = 1.0 / det;
        let sdir = [
            (dv2 * e1[0] - dv1 * e2[0]) * r,
            (dv2 * e1[1] - dv1 * e2[1]) * r,
            (dv2 * e1[2] - dv1 * e2[2]) * r,
        ];
        let tdir = [
            (du1 * e2[0] - du2 * e1[0]) * r,
            (du1 * e2[1] - du2 * e1[1]) * r,
            (du1 * e2[2] - du2 * e1[2]) * r,
        ];
        for &idx in &[i0, i1, i2] {
            tan1[idx][0] += sdir[0];
            tan1[idx][1] += sdir[1];
            tan1[idx][2] += sdir[2];
            tan2[idx][0] += tdir[0];
            tan2[idx][1] += tdir[1];
            tan2[idx][2] += tdir[2];
        }
    }

    let mut out = Vec::with_capacity(n);
    for i in 0..n {
        let norm = normals.get(i).copied().unwrap_or([0.0, 1.0, 0.0]);
        let t = tan1[i];
        let ndt = norm[0] * t[0] + norm[1] * t[1] + norm[2] * t[2];
        let ortho = [
            t[0] - norm[0] * ndt,
            t[1] - norm[1] * ndt,
            t[2] - norm[2] * ndt,
        ];
        let len2 = ortho[0] * ortho[0] + ortho[1] * ortho[1] + ortho[2] * ortho[2];
        if len2 < 1e-8 {
            out.push(fallback_tangent(norm));
        } else {
            let inv = len2.sqrt().recip();
            let tn = [ortho[0] * inv, ortho[1] * inv, ortho[2] * inv];
            let c = cross3(norm, tn);
            let b = tan2[i];
            let w = if c[0] * b[0] + c[1] * b[1] + c[2] * b[2] < 0.0 {
                -1.0
            } else {
                1.0
            };
            out.push([tn[0], tn[1], tn[2], w]);
        }
    }
    out
}

/// Builds a reference ground grid positioned cleanly at `y = bbox_min.y`.
fn build_ground_grid(center: [f32; 3], min_y: f32, radius: f32) -> Vec<GridVertex> {
    let half = (radius * 2.4).max(2.0);
    let divisions = 12i32;
    let step = half / (divisions as f32 * 0.5);
    let half_span = step * (divisions as f32 * 0.5);
    let y = min_y - 0.002;
    let cx = center[0];
    let cz = center[2];

    let mut verts = Vec::with_capacity(((divisions + 1) * 4) as usize);
    for i in -(divisions / 2)..=(divisions / 2) {
        let offset = i as f32 * step;
        let is_axis = i == 0;
        let col_x = if is_axis {
            [0.32, 0.52, 0.85, 0.85]
        } else {
            [0.24, 0.27, 0.34, 0.55]
        };
        let col_z = if is_axis {
            [0.82, 0.36, 0.40, 0.85]
        } else {
            [0.24, 0.27, 0.34, 0.55]
        };
        // Line parallel to Z
        verts.push(GridVertex {
            position: [cx + offset, y, cz - half_span],
            color: col_x,
        });
        verts.push(GridVertex {
            position: [cx + offset, y, cz + half_span],
            color: col_x,
        });
        // Line parallel to X
        verts.push(GridVertex {
            position: [cx - half_span, y, cz + offset],
            color: col_z,
        });
        verts.push(GridVertex {
            position: [cx + half_span, y, cz + offset],
            color: col_z,
        });
    }
    verts
}

/// Creates a lightweight procedural fallback cube mesh so Model mode always has
/// clean geometry even if opened without a file yet.
pub fn demo_cube_model() -> LoadedModel {
    type CubeFace = ([f32; 3], [[f32; 3]; 4], [f32; 4]);
    let faces: [CubeFace; 6] = [
        (
            [0.0, 0.0, 1.0],
            [
                [-0.6, -0.6, 0.6],
                [0.6, -0.6, 0.6],
                [0.6, 0.6, 0.6],
                [-0.6, 0.6, 0.6],
            ],
            [0.45, 0.68, 0.91, 1.0],
        ),
        (
            [0.0, 0.0, -1.0],
            [
                [0.6, -0.6, -0.6],
                [-0.6, -0.6, -0.6],
                [-0.6, 0.6, -0.6],
                [0.6, 0.6, -0.6],
            ],
            [0.78, 0.47, 0.87, 1.0],
        ),
        (
            [0.0, 1.0, 0.0],
            [
                [-0.6, 0.6, 0.6],
                [0.6, 0.6, 0.6],
                [0.6, 0.6, -0.6],
                [-0.6, 0.6, -0.6],
            ],
            [0.34, 0.80, 0.82, 1.0],
        ),
        (
            [0.0, -1.0, 0.0],
            [
                [-0.6, -0.6, -0.6],
                [0.6, -0.6, -0.6],
                [0.6, -0.6, 0.6],
                [-0.6, -0.6, 0.6],
            ],
            [0.63, 0.76, 0.51, 1.0],
        ),
        (
            [1.0, 0.0, 0.0],
            [
                [0.6, -0.6, 0.6],
                [0.6, -0.6, -0.6],
                [0.6, 0.6, -0.6],
                [0.6, 0.6, 0.6],
            ],
            [0.87, 0.76, 0.52, 1.0],
        ),
        (
            [-1.0, 0.0, 0.0],
            [
                [-0.6, -0.6, -0.6],
                [-0.6, -0.6, 0.6],
                [-0.6, 0.6, 0.6],
                [-0.6, 0.6, -0.6],
            ],
            [0.82, 0.45, 0.47, 1.0],
        ),
    ];

    let quad_uvs = [[0.0, 1.0], [1.0, 1.0], [1.0, 0.0], [0.0, 0.0]];
    let mut vertices = Vec::with_capacity(24);
    let mut indices = Vec::with_capacity(36);
    for (normal, quad, color) in faces {
        let base = vertices.len() as u32;
        let tangent = fallback_tangent(normal);
        for (i, pos) in quad.into_iter().enumerate() {
            vertices.push(ModelVertex {
                position: pos,
                normal,
                color,
                uv: quad_uvs[i],
                tangent,
            });
        }
        indices.extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
    }
    let wire_indices = build_wireframe_indices(&indices);
    LoadedModel {
        vertices,
        indices,
        wire_indices,
        batches: vec![ModelDrawBatch {
            index_start: 0,
            index_count: 36,
            material_index: 0,
        }],
        materials: vec![LoadedMaterial {
            base_color_factor: [1.0, 1.0, 1.0, 1.0],
            metallic_factor: 0.15,
            roughness_factor: 0.35,
            ..Default::default()
        }],
        stats: ModelStats {
            name: "Velum Demo Cube".into(),
            vertices: 24,
            triangles: 12,
            submeshes: 1,
            textures: 0,
            bbox_min: [-0.6, -0.6, -0.6],
            bbox_max: [0.6, 0.6, 0.6],
        },
        center: [0.0, 0.0, 0.0],
        radius: 1.04,
    }
}

#[derive(Clone, Debug)]
pub struct ComputeReadback {
    pub dispatch_count: u32,
    pub workgroups: u32,
    pub elapsed_ms: f32,
    pub values: Vec<f32>,
}

impl ComputeReadback {
    /// Formats a compact human-readable table of the first 24 values as `f32` and `hex`.
    pub fn preview_lines(&self) -> Vec<String> {
        let mut lines = Vec::new();
        for (row, chunk) in self
            .values
            .iter()
            .take(24)
            .collect::<Vec<_>>()
            .chunks(4)
            .enumerate()
        {
            let base = row * 4;
            let cells: Vec<String> = chunk
                .iter()
                .enumerate()
                .map(|(i, &&val)| {
                    let bits = val.to_bits();
                    format!("[{:02}] {:.4} (0x{:08x})", base + i, val, bits)
                })
                .collect();
            lines.push(cells.join("   "));
        }
        lines
    }
}

/// Live telemetry and diagnostics snapshot read by GPUI's `PreviewPane` header.
#[derive(Clone, Debug, Default)]
pub struct GpuStatus {
    pub adapter_name: String,
    pub backend: String,
    pub fps: f32,
    pub frame_ms: f32,
    pub init_error: Option<String>,
    pub compile_error: Option<String>,
    pub model_stats: Option<ModelStats>,
    pub compute_readback: Option<ComputeReadback>,
    pub snapshot_seq: u64,
    pub last_snapshot: Option<Result<PathBuf, String>>,
}

#[derive(Clone, Copy, Debug)]
struct OrbitCamera {
    yaw: f32,
    pitch: f32,
    distance: f32,
    fov_deg: f32,
    target: [f32; 3],
    default_target: [f32; 3],
    default_distance: f32,
}

impl OrbitCamera {
    fn for_bounds(center: [f32; 3], radius: f32) -> Self {
        let distance = (radius * 2.75).max(0.25);
        Self {
            yaw: 0.65,
            pitch: 0.42,
            distance,
            fov_deg: 45.0,
            target: center,
            default_target: center,
            default_distance: distance,
        }
    }

    fn set_lens_mm(&mut self, lens_mm: f32) {
        let mm = lens_mm.clamp(16.0, 200.0);
        // 35mm full-frame sensor height (24mm) vertical FOV — matches Blender camera lens mm.
        self.fov_deg = (2.0 * (12.0 / mm).atan()).to_degrees().clamp(12.0, 95.0);
    }

    fn reset(&mut self) {
        self.apply_preset(CameraPreset::ThreeQuarter);
    }

    fn apply_preset(&mut self, preset: CameraPreset) {
        let (yaw, pitch) = preset.angles();
        self.yaw = yaw;
        self.pitch = pitch;
        self.target = self.default_target;
        self.distance = self.default_distance;
    }

    fn eye(&self) -> [f32; 3] {
        let cp = self.pitch.cos();
        [
            self.target[0] + self.distance * cp * self.yaw.sin(),
            self.target[1] + self.distance * self.pitch.sin(),
            self.target[2] + self.distance * cp * self.yaw.cos(),
        ]
    }

    fn mvp_and_view(&self, aspect: f32) -> ([[f32; 4]; 4], [[f32; 4]; 4], [f32; 3]) {
        let eye = self.eye();
        let view = mat4_look_at(eye, self.target, [0.0, 1.0, 0.0]);
        let near = (self.distance * 0.01).max(0.01);
        let far = (self.distance * 50.0).max(100.0);
        let proj = mat4_perspective(self.fov_deg.to_radians(), aspect.max(0.1), near, far);
        (mat4_mul(&proj, &view), view, eye)
    }
}

struct SharedState {
    mode: GpuMode,
    visible: bool,
    paused: bool,
    auto_orbit: bool,
    show_grid: bool,
    shading: ShadingMode,
    wireframe_overlay: bool,
    lighting: LightingPreset,
    ref_overlay: RefOverlayConfig,
    pending_ref_image: Option<Option<LoadedTexture>>,
    size: (u32, u32),
    resize_dirty: bool,
    redraw_dirty: bool,
    pending_shader: Option<String>,
    pending_compute: Option<String>,
    dispatch_requested: bool,
    workgroups: u32,
    pending_model: Option<LoadedModel>,
    pending_snapshot: Option<PathBuf>,
    reset_time: bool,
    reset_camera: bool,
    pending_camera_preset: Option<CameraPreset>,
    camera: OrbitCamera,
    mouse_xy: [f32; 2],
    mouse_down: bool,
    mouse_right_down: bool,
    last_mouse: Option<[f32; 2]>,
    shutdown: bool,
}

struct GpuShared {
    state: Mutex<SharedState>,
    wake: Condvar,
    status: Mutex<GpuStatus>,
}

impl GpuShared {
    fn notify(&self) {
        self.wake.notify_all();
    }
}

static HWND_REGISTRY: LazyLock<Mutex<HashMap<isize, Arc<GpuShared>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

/// Owns the native child Win32 `HWND` and the background `wgpu` render thread.
pub struct GpuViewportHost {
    shared: Arc<GpuShared>,
    #[cfg(windows)]
    hwnd_raw: isize,
    last_bounds: Option<(i32, i32, i32, i32)>,
    visible: bool,
    thread: Option<JoinHandle<()>>,
}

impl GpuViewportHost {
    pub fn spawn(
        window: &Window,
        bounds: Bounds<Pixels>,
        initial_mode: GpuMode,
        initial_shader: Option<String>,
        initial_compute: Option<String>,
        initial_model: Option<LoadedModel>,
    ) -> Result<Self, String> {
        #[cfg(not(windows))]
        {
            let _ = (
                window,
                bounds,
                initial_mode,
                initial_shader,
                initial_compute,
                initial_model,
            );
            Err("Native child-HWND wgpu viewport is currently implemented for Windows.".into())
        }

        #[cfg(windows)]
        {
            use raw_window_handle::{HasWindowHandle, RawWindowHandle};

            let handle = HasWindowHandle::window_handle(window)
                .map_err(|e| format!("Could not read GPUI window handle: {e}"))?;
            let parent_hwnd = match handle.as_raw() {
                RawWindowHandle::Win32(h) => h.hwnd.get(),
                _ => return Err("GPUI window does not expose a Win32 HWND.".into()),
            };

            let scale = window.scale_factor();
            let px_x = (f32::from(bounds.origin.x) * scale).round() as i32;
            let px_y = (f32::from(bounds.origin.y) * scale).round() as i32;
            let px_w = ((f32::from(bounds.size.width) * scale).round() as i32).max(16);
            let px_h = ((f32::from(bounds.size.height) * scale).round() as i32).max(16);

            let child_hwnd = create_child_hwnd(parent_hwnd, px_x, px_y, px_w, px_h)?;

            let camera = initial_model
                .as_ref()
                .map(|m| OrbitCamera::for_bounds(m.center, m.radius))
                .unwrap_or_else(|| OrbitCamera::for_bounds([0.0, 0.0, 0.0], 1.04));

            let shared = Arc::new(GpuShared {
                state: Mutex::new(SharedState {
                    mode: initial_mode,
                    visible: true,
                    paused: false,
                    auto_orbit: false,
                    show_grid: true,
                    shading: ShadingMode::Lit,
                    wireframe_overlay: false,
                    lighting: LightingPreset::Studio,
                    ref_overlay: RefOverlayConfig::default(),
                    pending_ref_image: None,
                    size: (px_w as u32, px_h as u32),
                    resize_dirty: false,
                    redraw_dirty: true,
                    pending_shader: Some(
                        initial_shader.unwrap_or_else(|| DEFAULT_DEMO_SHADER.to_owned()),
                    ),
                    pending_compute: Some(
                        initial_compute.unwrap_or_else(|| DEFAULT_COMPUTE_SHADER.to_owned()),
                    ),
                    dispatch_requested: initial_mode == GpuMode::Compute,
                    workgroups: (COMPUTE_BUFFER_LEN as u32).div_ceil(64),
                    pending_model: initial_model,
                    pending_snapshot: None,
                    reset_time: false,
                    reset_camera: false,
                    pending_camera_preset: None,
                    camera,
                    mouse_xy: [0.0, 0.0],
                    mouse_down: false,
                    mouse_right_down: false,
                    last_mouse: None,
                    shutdown: false,
                }),
                wake: Condvar::new(),
                status: Mutex::new(GpuStatus::default()),
            });

            if let Ok(mut reg) = HWND_REGISTRY.lock() {
                reg.insert(child_hwnd, shared.clone());
            }

            let thread_shared = shared.clone();
            let handle = thread::Builder::new()
                .name("velum-wgpu-viewport".into())
                .spawn(move || {
                    run_gpu_thread(child_hwnd, thread_shared);
                })
                .map_err(|e| {
                    if let Ok(mut reg) = HWND_REGISTRY.lock() {
                        reg.remove(&child_hwnd);
                    }
                    destroy_child_hwnd(child_hwnd);
                    format!("Failed to spawn wgpu render thread: {e}")
                })?;

            Ok(Self {
                shared,
                hwnd_raw: child_hwnd,
                last_bounds: Some((px_x, px_y, px_w, px_h)),
                visible: true,
                thread: Some(handle),
            })
        }
    }

    pub fn sync_bounds(&mut self, bounds: Bounds<Pixels>, visible: bool, window: &Window) {
        let scale = window.scale_factor();
        let px_x = (f32::from(bounds.origin.x) * scale).round() as i32;
        let px_y = (f32::from(bounds.origin.y) * scale).round() as i32;
        let px_w = (f32::from(bounds.size.width) * scale).round() as i32;
        let px_h = (f32::from(bounds.size.height) * scale).round() as i32;

        let should_show = visible && px_w >= 16 && px_h >= 16;
        let rect_key = (px_x, px_y, px_w.max(16), px_h.max(16));

        #[cfg(windows)]
        {
            if self.last_bounds != Some(rect_key) && px_w >= 16 && px_h >= 16 {
                move_child_hwnd(
                    self.hwnd_raw,
                    rect_key.0,
                    rect_key.1,
                    rect_key.2,
                    rect_key.3,
                );
                self.last_bounds = Some(rect_key);
                if let Ok(mut st) = self.shared.state.lock() {
                    st.size = (rect_key.2 as u32, rect_key.3 as u32);
                    st.resize_dirty = true;
                    st.redraw_dirty = true;
                }
                self.shared.notify();
            }
            if self.visible != should_show {
                show_child_hwnd(self.hwnd_raw, should_show);
                self.visible = should_show;
                if let Ok(mut st) = self.shared.state.lock() {
                    st.visible = should_show;
                    if should_show {
                        st.redraw_dirty = true;
                    }
                }
                self.shared.notify();
            }
        }
    }

    pub fn set_visible(&mut self, visible: bool) {
        if self.visible == visible {
            return;
        }
        #[cfg(windows)]
        show_child_hwnd(self.hwnd_raw, visible);
        self.visible = visible;
        if let Ok(mut st) = self.shared.state.lock() {
            st.visible = visible;
            if visible {
                st.redraw_dirty = true;
            }
        }
        self.shared.notify();
    }

    pub fn set_mode(&self, mode: GpuMode) {
        if let Ok(mut st) = self.shared.state.lock() {
            st.mode = mode;
            st.redraw_dirty = true;
            if mode == GpuMode::Compute {
                st.dispatch_requested = true;
            }
        }
        self.shared.notify();
    }

    pub fn set_shader_source(&self, source: String) {
        if let Ok(mut st) = self.shared.state.lock() {
            st.pending_shader = Some(source);
            st.redraw_dirty = true;
        }
        self.shared.notify();
    }

    pub fn set_compute_source(&self, source: String, run_now: bool) {
        if let Ok(mut st) = self.shared.state.lock() {
            st.pending_compute = Some(source);
            if run_now {
                st.dispatch_requested = true;
            }
            st.redraw_dirty = true;
        }
        self.shared.notify();
    }

    pub fn trigger_compute_dispatch(&self, workgroups: u32) {
        if let Ok(mut st) = self.shared.state.lock() {
            st.workgroups = workgroups.clamp(1, 64);
            st.dispatch_requested = true;
            st.redraw_dirty = true;
        }
        self.shared.notify();
    }

    pub fn set_model(&self, model: LoadedModel) {
        if let Ok(mut st) = self.shared.state.lock() {
            st.camera = OrbitCamera::for_bounds(model.center, model.radius);
            st.pending_model = Some(model);
            st.redraw_dirty = true;
        }
        self.shared.notify();
    }

    pub fn set_paused(&self, paused: bool) {
        if let Ok(mut st) = self.shared.state.lock() {
            st.paused = paused;
            st.redraw_dirty = true;
        }
        self.shared.notify();
    }

    pub fn reset_time(&self) {
        if let Ok(mut st) = self.shared.state.lock() {
            st.reset_time = true;
            st.redraw_dirty = true;
        }
        self.shared.notify();
    }

    pub fn set_shading(&self, shading: ShadingMode) {
        if let Ok(mut st) = self.shared.state.lock() {
            st.shading = shading;
            st.redraw_dirty = true;
        }
        self.shared.notify();
    }

    pub fn set_wireframe_overlay(&self, enabled: bool) {
        if let Ok(mut st) = self.shared.state.lock() {
            st.wireframe_overlay = enabled;
            st.redraw_dirty = true;
        }
        self.shared.notify();
    }

    pub fn set_lens_mm(&self, lens_mm: f32) {
        if let Ok(mut st) = self.shared.state.lock() {
            st.camera.set_lens_mm(lens_mm);
            st.redraw_dirty = true;
        }
        self.shared.notify();
    }

    pub fn set_ref_overlay(&self, cfg: RefOverlayConfig) {
        if let Ok(mut st) = self.shared.state.lock() {
            st.ref_overlay = cfg;
            st.redraw_dirty = true;
        }
        self.shared.notify();
    }

    pub fn set_ref_image(&self, tex: Option<LoadedTexture>) {
        if let Ok(mut st) = self.shared.state.lock() {
            st.pending_ref_image = Some(tex);
            st.redraw_dirty = true;
        }
        self.shared.notify();
    }

    pub fn set_lighting(&self, lighting: LightingPreset) {
        if let Ok(mut st) = self.shared.state.lock() {
            st.lighting = lighting;
            st.redraw_dirty = true;
        }
        self.shared.notify();
    }

    pub fn set_camera_preset(&self, preset: CameraPreset) {
        if let Ok(mut st) = self.shared.state.lock() {
            st.pending_camera_preset = Some(preset);
            st.redraw_dirty = true;
        }
        self.shared.notify();
    }

    pub fn set_auto_orbit(&self, auto_orbit: bool) {
        if let Ok(mut st) = self.shared.state.lock() {
            st.auto_orbit = auto_orbit;
            st.redraw_dirty = true;
        }
        self.shared.notify();
    }

    pub fn set_show_grid(&self, show_grid: bool) {
        if let Ok(mut st) = self.shared.state.lock() {
            st.show_grid = show_grid;
            st.redraw_dirty = true;
        }
        self.shared.notify();
    }

    pub fn reset_camera(&self) {
        if let Ok(mut st) = self.shared.state.lock() {
            st.reset_camera = true;
            st.redraw_dirty = true;
        }
        self.shared.notify();
    }

    pub fn request_snapshot(&self, dest: PathBuf) {
        if let Ok(mut st) = self.shared.state.lock() {
            st.pending_snapshot = Some(dest);
            st.redraw_dirty = true;
        }
        self.shared.notify();
    }

    pub fn status(&self) -> GpuStatus {
        self.shared
            .status
            .lock()
            .map(|s| s.clone())
            .unwrap_or_default()
    }
}

impl Drop for GpuViewportHost {
    fn drop(&mut self) {
        if let Ok(mut st) = self.shared.state.lock() {
            st.shutdown = true;
        }
        self.shared.notify();
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
        #[cfg(windows)]
        {
            if let Ok(mut reg) = HWND_REGISTRY.lock() {
                reg.remove(&self.hwnd_raw);
            }
            destroy_child_hwnd(self.hwnd_raw);
        }
    }
}

// ============================================================================
// Dedicated wgpu Render & Compute Thread (DX12 / Vulkan)
// ============================================================================

#[cfg(windows)]
fn run_gpu_thread(hwnd_raw: isize, shared: Arc<GpuShared>) {
    let mut engine = match GpuEngine::init(hwnd_raw, &shared) {
        Ok(engine) => engine,
        Err(err) => {
            if let Ok(mut st) = shared.status.lock() {
                st.init_error = Some(err);
            }
            return;
        }
    };

    let mut elapsed_time: f32 = 0.0;
    let mut frame_index: u32 = 0;
    let mut last_tick = Instant::now();
    let mut fps_accum: f32 = 0.0;
    let mut fps_frames: u32 = 0;

    loop {
        let (
            mode,
            visible,
            paused,
            auto_orbit,
            show_grid,
            shading,
            wireframe_overlay,
            lighting,
            ref_overlay,
            pending_ref_image,
            size,
            resize_dirty,
            pending_shader,
            pending_compute,
            dispatch_requested,
            workgroups,
            pending_model,
            pending_snapshot,
            reset_time,
            camera,
            mouse,
            should_render,
        ) = {
            let mut st = match shared.state.lock() {
                Ok(g) => g,
                Err(_) => break,
            };
            loop {
                if st.shutdown {
                    return;
                }
                let animating = st.visible
                    && ((st.mode == GpuMode::Shader && !st.paused)
                        || (st.mode == GpuMode::Model && st.auto_orbit));
                let has_work = st.resize_dirty
                    || st.pending_shader.is_some()
                    || st.pending_compute.is_some()
                    || st.pending_model.is_some()
                    || st.pending_ref_image.is_some()
                    || st.pending_snapshot.is_some()
                    || st.dispatch_requested
                    || st.reset_time
                    || st.reset_camera
                    || st.pending_camera_preset.is_some()
                    || (st.visible && st.redraw_dirty);

                if has_work || animating {
                    break;
                }
                st = match shared.wake.wait(st) {
                    Ok(g) => g,
                    Err(_) => return,
                };
            }

            if let Some(preset) = st.pending_camera_preset.take() {
                st.camera.apply_preset(preset);
            } else if st.reset_camera {
                st.camera.reset();
            }
            let out = (
                st.mode,
                st.visible,
                st.paused,
                st.auto_orbit,
                st.show_grid,
                st.shading,
                st.wireframe_overlay,
                st.lighting,
                st.ref_overlay,
                st.pending_ref_image.take(),
                st.size,
                st.resize_dirty,
                st.pending_shader.take(),
                st.pending_compute.take(),
                st.dispatch_requested,
                st.workgroups,
                st.pending_model.take(),
                st.pending_snapshot.take(),
                st.reset_time,
                st.camera,
                [
                    st.mouse_xy[0],
                    st.mouse_xy[1],
                    if st.mouse_down { 1.0 } else { 0.0 },
                    0.0,
                ],
                st.visible,
            );
            st.resize_dirty = false;
            st.redraw_dirty = false;
            st.dispatch_requested = false;
            st.reset_time = false;
            st.reset_camera = false;
            out
        };

        if reset_time {
            elapsed_time = 0.0;
            frame_index = 0;
        }

        if resize_dirty && size.0 >= 16 && size.1 >= 16 {
            engine.resize(size.0, size.1);
        }

        if let Some(src) = pending_shader {
            engine.compile_fragment_shader(&src, &shared);
        }
        if let Some(src) = pending_compute {
            engine.compile_compute_shader(&src, &shared);
        }
        if let Some(model) = pending_model {
            engine.upload_model(model, &shared);
        }
        if let Some(ref_img_opt) = pending_ref_image {
            engine.upload_reference_image(ref_img_opt);
        }
        if dispatch_requested {
            engine.run_compute_dispatch(elapsed_time, workgroups, &shared);
        }

        let now = Instant::now();
        let dt = now.duration_since(last_tick).as_secs_f32().min(0.1);
        last_tick = now;

        if mode == GpuMode::Shader && !paused {
            elapsed_time += dt;
            frame_index = frame_index.wrapping_add(1);
        }
        if mode == GpuMode::Model && auto_orbit {
            if let Ok(mut st) = shared.state.lock() {
                st.camera.yaw += dt * 0.65;
            }
        }

        let active_cam = if auto_orbit {
            shared.state.lock().map(|s| s.camera).unwrap_or(camera)
        } else {
            camera
        };

        if let Some(dest) = pending_snapshot {
            let res = engine.capture_snapshot_png(
                &dest,
                mode,
                shading,
                wireframe_overlay,
                lighting,
                show_grid,
                ref_overlay,
                elapsed_time,
                frame_index,
                mouse,
                active_cam,
            );
            if let Ok(mut st) = shared.status.lock() {
                st.snapshot_seq = st.snapshot_seq.wrapping_add(1);
                st.last_snapshot = Some(res);
            }
        }

        if should_render {
            let render_start = Instant::now();
            engine.render_frame(
                mode,
                shading,
                wireframe_overlay,
                lighting,
                show_grid,
                ref_overlay,
                elapsed_time,
                frame_index,
                mouse,
                active_cam,
            );
            let frame_ms = render_start.elapsed().as_secs_f32() * 1000.0;

            fps_accum += dt;
            fps_frames += 1;
            if fps_accum >= 0.35 || !(mode == GpuMode::Shader && !paused) {
                let fps = if fps_accum > 0.001 {
                    fps_frames as f32 / fps_accum
                } else {
                    0.0
                };
                if let Ok(mut st) = shared.status.lock() {
                    st.fps = fps;
                    st.frame_ms = frame_ms;
                }
                fps_accum = 0.0;
                fps_frames = 0;
            }
        }

        let animating = visible
            && ((mode == GpuMode::Shader && !paused) || (mode == GpuMode::Model && auto_orbit));
        if animating {
            if let Ok(st) = shared.state.lock() {
                if !st.shutdown && !st.redraw_dirty && !st.resize_dirty {
                    let _ = shared.wake.wait_timeout(st, Duration::from_millis(16));
                }
            }
        }
    }
}

#[cfg(windows)]
struct GpuMaterial {
    _uniform_buf: wgpu::Buffer,
    _textures: Vec<wgpu::Texture>,
    bind_group: wgpu::BindGroup,
    alpha_blend: bool,
}

#[cfg(windows)]
struct GpuEngine {
    surface: wgpu::Surface<'static>,
    device: wgpu::Device,
    queue: wgpu::Queue,
    config: wgpu::SurfaceConfiguration,
    depth_view: wgpu::TextureView,

    // Fragment shader playground resources
    shader_uniform_buf: wgpu::Buffer,
    shader_bgl: wgpu::BindGroupLayout,
    shader_bg: wgpu::BindGroup,
    shader_pipeline: Option<wgpu::RenderPipeline>,

    // 3D PBR model viewer + reference ground grid + native reference ghost overlay
    model_uniform_buf: wgpu::Buffer,
    model_bg: wgpu::BindGroup,
    model_wire_uniform_buf: wgpu::Buffer,
    model_wire_bind_group: wgpu::BindGroup,
    material_bgl: wgpu::BindGroupLayout,
    material_sampler: wgpu::Sampler,
    fallback_white_view: wgpu::TextureView,
    fallback_mr_view: wgpu::TextureView,
    fallback_normal_view: wgpu::TextureView,
    fallback_black_view: wgpu::TextureView,
    model_lit_pipeline: wgpu::RenderPipeline,
    model_blend_pipeline: wgpu::RenderPipeline,
    model_wire_pipeline: wgpu::RenderPipeline,
    model_wire_overlay_pipeline: wgpu::RenderPipeline,
    ref_overlay_uniform_buf: wgpu::Buffer,
    ref_overlay_bgl: wgpu::BindGroupLayout,
    ref_overlay_pipeline: wgpu::RenderPipeline,
    ref_overlay_tex: Option<wgpu::Texture>,
    ref_overlay_bg: Option<wgpu::BindGroup>,
    ref_overlay_aspect: f32,
    grid_pipeline: wgpu::RenderPipeline,
    model_vbuf: wgpu::Buffer,
    model_ibuf: wgpu::Buffer,
    model_wbuf: wgpu::Buffer,
    model_batches: Vec<ModelDrawBatch>,
    model_materials: Vec<GpuMaterial>,
    model_wire_count: u32,
    grid_vbuf: wgpu::Buffer,
    grid_vert_count: u32,

    // Compute shader runner + visualizer resources
    compute_storage_buf: wgpu::Buffer,
    compute_readback_buf: wgpu::Buffer,
    compute_uniform_buf: wgpu::Buffer,
    compute_bgl: wgpu::BindGroupLayout,
    compute_bg: wgpu::BindGroup,
    compute_pipeline: Option<wgpu::ComputePipeline>,
    compute_dispatch_count: u32,
    vis_uniform_buf: wgpu::Buffer,
    vis_bg: wgpu::BindGroup,
    vis_pipeline: wgpu::RenderPipeline,
}

#[cfg(windows)]
impl GpuEngine {
    fn init(hwnd_raw: isize, shared: &Arc<GpuShared>) -> Result<Self, String> {
        use raw_window_handle::{
            RawDisplayHandle, RawWindowHandle, Win32WindowHandle, WindowsDisplayHandle,
        };
        use std::num::NonZeroIsize;

        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
            backends: wgpu::Backends::DX12 | wgpu::Backends::VULKAN,
            ..wgpu::InstanceDescriptor::new_without_display_handle()
        });

        let nz_hwnd = NonZeroIsize::new(hwnd_raw)
            .ok_or_else(|| "Invalid child Win32 HWND (0).".to_owned())?;
        let raw_window_handle = RawWindowHandle::Win32(Win32WindowHandle::new(nz_hwnd));
        let raw_display_handle = RawDisplayHandle::Windows(WindowsDisplayHandle::new());

        let surface = unsafe {
            instance
                .create_surface_unsafe(wgpu::SurfaceTargetUnsafe::RawHandle {
                    raw_display_handle: Some(raw_display_handle),
                    raw_window_handle,
                })
                .map_err(|e| format!("Failed to create wgpu surface: {e}"))?
        };

        let adapter =
            futures::executor::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
                power_preference: wgpu::PowerPreference::HighPerformance,
                compatible_surface: Some(&surface),
                force_fallback_adapter: false,
                apply_limit_buckets: false,
            }))
            .map_err(|e| format!("No compatible WebGPU/wgpu adapter found: {e}"))?;

        let info = adapter.get_info();
        let backend_label = format!("{:?}", info.backend);
        if let Ok(mut st) = shared.status.lock() {
            st.adapter_name = info.name.clone();
            st.backend = backend_label;
        }

        let (device, queue) =
            futures::executor::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
                label: Some("velum-wgpu-device"),
                required_features: wgpu::Features::empty(),
                required_limits:
                    wgpu::Limits::downlevel_defaults().using_resolution(adapter.limits()),
                ..Default::default()
            }))
            .map_err(|e| format!("Failed to create wgpu device: {e}"))?;

        let (w, h) = shared.state.lock().map(|s| s.size).unwrap_or((640, 480));
        let mut config = surface
            .get_default_config(&adapter, w.max(16), h.max(16))
            .ok_or_else(|| {
                "wgpu surface is not supported by the selected GPU adapter.".to_owned()
            })?;
        let caps = surface.get_capabilities(&adapter);
        if let Some(srgb_fmt) = caps.formats.iter().copied().find(|f| f.is_srgb()) {
            config.format = srgb_fmt;
        }
        if caps.present_modes.contains(&wgpu::PresentMode::Fifo) {
            config.present_mode = wgpu::PresentMode::Fifo;
        }
        let format = config.format;
        surface.configure(&device, &config);
        let depth_view = create_depth_view(&device, config.width, config.height);

        // --- Fragment shader playground ---
        let shader_uniform_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("shader-uniforms"),
            size: std::mem::size_of::<ShaderUniforms>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let shader_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("shader-bgl"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            }],
        });
        let shader_bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("shader-bg"),
            layout: &shader_bgl,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: shader_uniform_buf.as_entire_binding(),
            }],
        });

        // --- 3D PBR model viewer + ground grid ---
        let model_uniform_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("model-uniforms"),
            size: std::mem::size_of::<ModelUniforms>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let model_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("model-bgl"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            }],
        });
        let model_bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("model-bg"),
            layout: &model_bgl,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: model_uniform_buf.as_entire_binding(),
            }],
        });
        let model_wire_uniform_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("model-wire-uniforms"),
            size: std::mem::size_of::<ModelUniforms>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let model_wire_bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("model-wire-bg"),
            layout: &model_bgl,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: model_wire_uniform_buf.as_entire_binding(),
            }],
        });
        let material_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("material-bgl"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        multisampled: false,
                        view_dimension: wgpu::TextureViewDimension::D2,
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        multisampled: false,
                        view_dimension: wgpu::TextureViewDimension::D2,
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 3,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        multisampled: false,
                        view_dimension: wgpu::TextureViewDimension::D2,
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 4,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 5,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        multisampled: false,
                        view_dimension: wgpu::TextureViewDimension::D2,
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 6,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        multisampled: false,
                        view_dimension: wgpu::TextureViewDimension::D2,
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                    },
                    count: None,
                },
            ],
        });
        let material_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("pbr-sampler"),
            address_mode_u: wgpu::AddressMode::Repeat,
            address_mode_v: wgpu::AddressMode::Repeat,
            address_mode_w: wgpu::AddressMode::Repeat,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::MipmapFilterMode::Linear,
            ..Default::default()
        });
        let (_, fallback_white_view) = create_rgba_texture(
            &device,
            &queue,
            "fallback-white",
            1,
            1,
            &[255, 255, 255, 255],
            wgpu::TextureFormat::Rgba8UnormSrgb,
        );
        let (_, fallback_mr_view) = create_rgba_texture(
            &device,
            &queue,
            "fallback-mr",
            1,
            1,
            &[255, 255, 255, 255],
            wgpu::TextureFormat::Rgba8Unorm,
        );
        let (_, fallback_normal_view) = create_rgba_texture(
            &device,
            &queue,
            "fallback-normal",
            1,
            1,
            &[128, 128, 255, 255],
            wgpu::TextureFormat::Rgba8Unorm,
        );
        let (_, fallback_black_view) = create_rgba_texture(
            &device,
            &queue,
            "fallback-black",
            1,
            1,
            &[0, 0, 0, 255],
            wgpu::TextureFormat::Rgba8UnormSrgb,
        );

        let model_module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("velum-model-shader"),
            source: wgpu::ShaderSource::Wgsl(MODEL_SHADER.into()),
        });
        let model_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("model-layout"),
            bind_group_layouts: &[Some(&model_bgl), Some(&material_bgl)],
            immediate_size: 0,
        });
        let vertex_layout = wgpu::VertexBufferLayout {
            array_stride: std::mem::size_of::<ModelVertex>() as u64,
            step_mode: wgpu::VertexStepMode::Vertex,
            attributes: &[
                wgpu::VertexAttribute {
                    offset: 0,
                    shader_location: 0,
                    format: wgpu::VertexFormat::Float32x3,
                },
                wgpu::VertexAttribute {
                    offset: 12,
                    shader_location: 1,
                    format: wgpu::VertexFormat::Float32x3,
                },
                wgpu::VertexAttribute {
                    offset: 24,
                    shader_location: 2,
                    format: wgpu::VertexFormat::Float32x4,
                },
                wgpu::VertexAttribute {
                    offset: 40,
                    shader_location: 3,
                    format: wgpu::VertexFormat::Float32x2,
                },
                wgpu::VertexAttribute {
                    offset: 48,
                    shader_location: 4,
                    format: wgpu::VertexFormat::Float32x4,
                },
            ],
        };
        let model_lit_pipeline = create_model_pipeline(
            &device,
            &model_layout,
            &model_module,
            &vertex_layout,
            format,
            wgpu::PrimitiveTopology::TriangleList,
            wgpu::BlendState::REPLACE,
            true,
            wgpu::CompareFunction::Less,
        );
        let model_blend_pipeline = create_model_pipeline(
            &device,
            &model_layout,
            &model_module,
            &vertex_layout,
            format,
            wgpu::PrimitiveTopology::TriangleList,
            wgpu::BlendState::ALPHA_BLENDING,
            false,
            wgpu::CompareFunction::Less,
        );
        let model_wire_pipeline = create_model_pipeline(
            &device,
            &model_layout,
            &model_module,
            &vertex_layout,
            format,
            wgpu::PrimitiveTopology::LineList,
            wgpu::BlendState::REPLACE,
            true,
            wgpu::CompareFunction::Less,
        );
        let model_wire_overlay_pipeline = create_model_pipeline(
            &device,
            &model_layout,
            &model_module,
            &vertex_layout,
            format,
            wgpu::PrimitiveTopology::LineList,
            wgpu::BlendState::ALPHA_BLENDING,
            false,
            wgpu::CompareFunction::LessEqual,
        );

        // Fullscreen native reference ghost/split/diff overlay pipeline
        let ref_overlay_uniform_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("ref-overlay-uniforms"),
            size: std::mem::size_of::<RefOverlayUniforms>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let ref_overlay_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("ref-overlay-bgl"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        multisampled: false,
                        view_dimension: wgpu::TextureViewDimension::D2,
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });
        let ref_overlay_module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("velum-ref-overlay-shader"),
            source: wgpu::ShaderSource::Wgsl(REF_OVERLAY_SHADER.into()),
        });
        let ref_overlay_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("ref-overlay-layout"),
            bind_group_layouts: &[Some(&ref_overlay_bgl)],
            immediate_size: 0,
        });
        let ref_overlay_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("velum-ref-overlay-pipeline"),
            layout: Some(&ref_overlay_layout),
            vertex: wgpu::VertexState {
                module: &ref_overlay_module,
                entry_point: Some("vs_ref"),
                buffers: &[],
                compilation_options: Default::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &ref_overlay_module,
                entry_point: Some("fs_ref"),
                targets: &[Some(wgpu::ColorTargetState {
                    format,
                    blend: Some(wgpu::BlendState::ALPHA_BLENDING),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
                compilation_options: Default::default(),
            }),
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });

        let grid_module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("velum-grid-shader"),
            source: wgpu::ShaderSource::Wgsl(GRID_SHADER.into()),
        });
        let grid_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("grid-layout"),
            bind_group_layouts: &[Some(&model_bgl)],
            immediate_size: 0,
        });
        let grid_vlayout = wgpu::VertexBufferLayout {
            array_stride: std::mem::size_of::<GridVertex>() as u64,
            step_mode: wgpu::VertexStepMode::Vertex,
            attributes: &[
                wgpu::VertexAttribute {
                    offset: 0,
                    shader_location: 0,
                    format: wgpu::VertexFormat::Float32x3,
                },
                wgpu::VertexAttribute {
                    offset: 12,
                    shader_location: 1,
                    format: wgpu::VertexFormat::Float32x4,
                },
            ],
        };
        let grid_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("velum-grid-pipeline"),
            layout: Some(&grid_layout),
            vertex: wgpu::VertexState {
                module: &grid_module,
                entry_point: Some("vs_grid"),
                buffers: &[Some(grid_vlayout)],
                compilation_options: Default::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &grid_module,
                entry_point: Some("fs_grid"),
                targets: &[Some(wgpu::ColorTargetState {
                    format,
                    blend: Some(wgpu::BlendState::ALPHA_BLENDING),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
                compilation_options: Default::default(),
            }),
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::LineList,
                ..Default::default()
            },
            depth_stencil: Some(wgpu::DepthStencilState {
                format: wgpu::TextureFormat::Depth32Float,
                depth_write_enabled: Some(false),
                depth_compare: Some(wgpu::CompareFunction::LessEqual),
                stencil: wgpu::StencilState::default(),
                bias: wgpu::DepthBiasState::default(),
            }),
            multisample: wgpu::MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });

        let fallback_model = demo_cube_model();
        let (model_vbuf, model_ibuf, model_wbuf, model_wire_count, grid_vbuf, grid_vert_count) =
            create_model_buffers(&device, &queue, &fallback_model);
        let model_materials = build_gpu_materials(
            &device,
            &queue,
            &material_bgl,
            &material_sampler,
            &fallback_white_view,
            &fallback_mr_view,
            &fallback_normal_view,
            &fallback_black_view,
            &fallback_model.materials,
        );
        let model_batches = fallback_model.batches.clone();
        if let Ok(mut st) = shared.status.lock() {
            st.model_stats = Some(fallback_model.stats);
        }

        // --- Compute runner + live buffer visualizer ---
        let compute_bytes = (COMPUTE_BUFFER_LEN * std::mem::size_of::<f32>()) as u64;
        let compute_storage_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("compute-storage"),
            size: compute_bytes,
            usage: wgpu::BufferUsages::STORAGE
                | wgpu::BufferUsages::COPY_SRC
                | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let compute_readback_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("compute-readback"),
            size: compute_bytes,
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let compute_uniform_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("compute-uniforms"),
            size: std::mem::size_of::<ComputeUniforms>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let compute_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("compute-bgl"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Storage { read_only: false },
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
            ],
        });
        let compute_bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("compute-bg"),
            layout: &compute_bgl,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: compute_storage_buf.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: compute_uniform_buf.as_entire_binding(),
                },
            ],
        });

        let vis_uniform_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("vis-uniforms"),
            size: std::mem::size_of::<VisUniforms>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let vis_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("vis-bgl"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Storage { read_only: true },
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
            ],
        });
        let vis_bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("vis-bg"),
            layout: &vis_bgl,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: compute_storage_buf.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: vis_uniform_buf.as_entire_binding(),
                },
            ],
        });
        let vis_module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("compute-vis-shader"),
            source: wgpu::ShaderSource::Wgsl(COMPUTE_VIS_SHADER.into()),
        });
        let vis_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("vis-layout"),
            bind_group_layouts: &[Some(&vis_bgl)],
            immediate_size: 0,
        });
        let vis_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("compute-vis-pipeline"),
            layout: Some(&vis_layout),
            vertex: wgpu::VertexState {
                module: &vis_module,
                entry_point: Some("vs_vis"),
                buffers: &[],
                compilation_options: Default::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &vis_module,
                entry_point: Some("fs_vis"),
                targets: &[Some(wgpu::ColorTargetState {
                    format,
                    blend: Some(wgpu::BlendState::REPLACE),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
                compilation_options: Default::default(),
            }),
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });

        Ok(Self {
            surface,
            device,
            queue,
            config,
            depth_view,
            shader_uniform_buf,
            shader_bgl,
            shader_bg,
            shader_pipeline: None,
            model_uniform_buf,
            model_bg,
            model_wire_uniform_buf,
            model_wire_bind_group,
            material_bgl,
            material_sampler,
            fallback_white_view,
            fallback_mr_view,
            fallback_normal_view,
            fallback_black_view,
            model_lit_pipeline,
            model_blend_pipeline,
            model_wire_pipeline,
            model_wire_overlay_pipeline,
            ref_overlay_uniform_buf,
            ref_overlay_bgl,
            ref_overlay_pipeline,
            ref_overlay_tex: None,
            ref_overlay_bg: None,
            ref_overlay_aspect: 1.0,
            grid_pipeline,
            model_vbuf,
            model_ibuf,
            model_wbuf,
            model_batches,
            model_materials,
            model_wire_count,
            grid_vbuf,
            grid_vert_count,
            compute_storage_buf,
            compute_readback_buf,
            compute_uniform_buf,
            compute_bgl,
            compute_bg,
            compute_pipeline: None,
            compute_dispatch_count: 0,
            vis_uniform_buf,
            vis_bg,
            vis_pipeline,
        })
    }

    fn resize(&mut self, width: u32, height: u32) {
        self.config.width = width.max(16);
        self.config.height = height.max(16);
        self.surface.configure(&self.device, &self.config);
        self.depth_view = create_depth_view(&self.device, self.config.width, self.config.height);
    }

    fn compile_fragment_shader(&mut self, user_source: &str, shared: &Arc<GpuShared>) {
        let (wgsl, vs_entry, fs_entry) = prepare_fragment_wgsl(user_source);
        let scope = self.device.push_error_scope(wgpu::ErrorFilter::Validation);
        let module = self
            .device
            .create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some("user-wgsl-shader"),
                source: wgpu::ShaderSource::Wgsl(wgsl.into()),
            });
        let layout = self
            .device
            .create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("user-shader-layout"),
                bind_group_layouts: &[Some(&self.shader_bgl)],
                immediate_size: 0,
            });
        let pipeline = self
            .device
            .create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("user-shader-pipeline"),
                layout: Some(&layout),
                vertex: wgpu::VertexState {
                    module: &module,
                    entry_point: Some(&vs_entry),
                    buffers: &[],
                    compilation_options: Default::default(),
                },
                fragment: Some(wgpu::FragmentState {
                    module: &module,
                    entry_point: Some(&fs_entry),
                    targets: &[Some(wgpu::ColorTargetState {
                        format: self.config.format,
                        blend: Some(wgpu::BlendState::REPLACE),
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                    compilation_options: Default::default(),
                }),
                primitive: wgpu::PrimitiveState::default(),
                depth_stencil: None,
                multisample: wgpu::MultisampleState::default(),
                multiview_mask: None,
                cache: None,
            });

        match futures::executor::block_on(scope.pop()) {
            None => {
                self.shader_pipeline = Some(pipeline);
                if let Ok(mut st) = shared.status.lock() {
                    st.compile_error = None;
                }
            }
            Some(err) => {
                if let Ok(mut st) = shared.status.lock() {
                    st.compile_error = Some(err.to_string());
                }
            }
        }
    }

    fn compile_compute_shader(&mut self, user_source: &str, shared: &Arc<GpuShared>) {
        let cs_entry =
            find_entry_point(user_source, "@compute").unwrap_or_else(|| "cs_main".to_owned());
        let scope = self.device.push_error_scope(wgpu::ErrorFilter::Validation);
        let module = self
            .device
            .create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some("user-compute-shader"),
                source: wgpu::ShaderSource::Wgsl(user_source.into()),
            });
        let layout = self
            .device
            .create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("user-compute-layout"),
                bind_group_layouts: &[Some(&self.compute_bgl)],
                immediate_size: 0,
            });
        let pipeline = self
            .device
            .create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some("user-compute-pipeline"),
                layout: Some(&layout),
                module: &module,
                entry_point: Some(&cs_entry),
                compilation_options: Default::default(),
                cache: None,
            });

        match futures::executor::block_on(scope.pop()) {
            None => {
                self.compute_pipeline = Some(pipeline);
                if let Ok(mut st) = shared.status.lock() {
                    st.compile_error = None;
                }
            }
            Some(err) => {
                if let Ok(mut st) = shared.status.lock() {
                    st.compile_error = Some(err.to_string());
                }
            }
        }
    }

    fn run_compute_dispatch(&mut self, elapsed: f32, workgroups: u32, shared: &Arc<GpuShared>) {
        let Some(pipeline) = &self.compute_pipeline else {
            return;
        };
        let start = Instant::now();
        self.compute_dispatch_count = self.compute_dispatch_count.wrapping_add(1);
        let uniforms = ComputeUniforms {
            time: elapsed,
            dispatch_count: self.compute_dispatch_count,
            len: COMPUTE_BUFFER_LEN as u32,
            _pad: 0,
        };
        self.queue
            .write_buffer(&self.compute_uniform_buf, 0, bytemuck::bytes_of(&uniforms));

        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("compute-dispatch-enc"),
            });
        {
            let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("compute-pass"),
                timestamp_writes: None,
            });
            pass.set_pipeline(pipeline);
            pass.set_bind_group(0, &self.compute_bg, &[]);
            pass.dispatch_workgroups(workgroups.max(1), 1, 1);
        }
        let copy_bytes = (COMPUTE_BUFFER_LEN * std::mem::size_of::<f32>()) as u64;
        encoder.copy_buffer_to_buffer(
            &self.compute_storage_buf,
            0,
            &self.compute_readback_buf,
            0,
            copy_bytes,
        );
        self.queue.submit(Some(encoder.finish()));

        let slice = self.compute_readback_buf.slice(..);
        let (tx, rx) = std::sync::mpsc::channel();
        slice.map_async(wgpu::MapMode::Read, move |res| {
            let _ = tx.send(res);
        });
        let _ = self.device.poll(wgpu::PollType::wait_indefinitely());
        if let Ok(Ok(())) = rx.recv() {
            if let Ok(data) = slice.get_mapped_range() {
                let values: Vec<f32> = bytemuck::cast_slice(&data).to_vec();
                drop(data);
                self.compute_readback_buf.unmap();
                let elapsed_ms = start.elapsed().as_secs_f32() * 1000.0;
                if let Ok(mut st) = shared.status.lock() {
                    st.compute_readback = Some(ComputeReadback {
                        dispatch_count: self.compute_dispatch_count,
                        workgroups: workgroups.max(1),
                        elapsed_ms,
                        values,
                    });
                }
            } else {
                self.compute_readback_buf.unmap();
            }
        }
    }

    fn upload_model(&mut self, model: LoadedModel, shared: &Arc<GpuShared>) {
        let (vbuf, ibuf, wbuf, wcount, gbuf, gcount) =
            create_model_buffers(&self.device, &self.queue, &model);
        let materials = build_gpu_materials(
            &self.device,
            &self.queue,
            &self.material_bgl,
            &self.material_sampler,
            &self.fallback_white_view,
            &self.fallback_mr_view,
            &self.fallback_normal_view,
            &self.fallback_black_view,
            &model.materials,
        );
        self.model_vbuf = vbuf;
        self.model_ibuf = ibuf;
        self.model_wbuf = wbuf;
        self.model_wire_count = wcount;
        self.model_batches = model.batches;
        self.model_materials = materials;
        self.grid_vbuf = gbuf;
        self.grid_vert_count = gcount;
        if let Ok(mut st) = shared.status.lock() {
            st.model_stats = Some(model.stats);
            st.compile_error = None;
        }
    }

    fn upload_reference_image(&mut self, img: Option<LoadedTexture>) {
        let Some(tex_data) = img else {
            self.ref_overlay_tex = None;
            self.ref_overlay_bg = None;
            self.ref_overlay_aspect = 1.0;
            return;
        };
        let (tex, view) = create_rgba_texture(
            &self.device,
            &self.queue,
            "ref-overlay-tex",
            tex_data.width,
            tex_data.height,
            &tex_data.rgba,
            wgpu::TextureFormat::Rgba8UnormSrgb,
        );
        let bg = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("ref-overlay-bg"),
            layout: &self.ref_overlay_bgl,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: self.ref_overlay_uniform_buf.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(&view),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::Sampler(&self.material_sampler),
                },
            ],
        });
        self.ref_overlay_aspect = tex_data.width as f32 / tex_data.height.max(1) as f32;
        self.ref_overlay_tex = Some(tex);
        self.ref_overlay_bg = Some(bg);
    }

    #[allow(clippy::too_many_arguments)]
    fn encode_scene_pass(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        color_view: &wgpu::TextureView,
        depth_view: &wgpu::TextureView,
        width: u32,
        height: u32,
        mode: GpuMode,
        shading: ShadingMode,
        wireframe_overlay: bool,
        lighting: LightingPreset,
        show_grid: bool,
        ref_overlay: RefOverlayConfig,
        elapsed: f32,
        frame: u32,
        mouse: [f32; 4],
        camera: OrbitCamera,
    ) {
        match mode {
            GpuMode::Shader => {
                let uniforms = ShaderUniforms {
                    resolution: [width as f32, height as f32],
                    time: elapsed,
                    frame,
                    mouse,
                };
                self.queue
                    .write_buffer(&self.shader_uniform_buf, 0, bytemuck::bytes_of(&uniforms));

                let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("shader-pass"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: color_view,
                        depth_slice: None,
                        resolve_target: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Clear(wgpu::Color {
                                r: 0.08,
                                g: 0.09,
                                b: 0.12,
                                a: 1.0,
                            }),
                            store: wgpu::StoreOp::Store,
                        },
                    })],
                    depth_stencil_attachment: None,
                    occlusion_query_set: None,
                    timestamp_writes: None,
                    multiview_mask: None,
                });
                if let Some(pipeline) = &self.shader_pipeline {
                    pass.set_pipeline(pipeline);
                    pass.set_bind_group(0, &self.shader_bg, &[]);
                    pass.draw(0..3, 0..1);
                }
            }
            GpuMode::Model => {
                let aspect = width as f32 / height.max(1) as f32;
                let (mvp, view_mat, eye) = camera.mvp_and_view(aspect);
                let uniforms = ModelUniforms {
                    mvp,
                    view_mat,
                    camera_pos: [eye[0], eye[1], eye[2], 1.0],
                    mode_and_pad: [shading.shader_index(), lighting.shader_index(), 0, 0],
                };
                self.queue
                    .write_buffer(&self.model_uniform_buf, 0, bytemuck::bytes_of(&uniforms));
                let [bg_r, bg_g, bg_b] = lighting.clear_rgb();

                {
                    let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                        label: Some("model-pass"),
                        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                            view: color_view,
                            depth_slice: None,
                            resolve_target: None,
                            ops: wgpu::Operations {
                                load: wgpu::LoadOp::Clear(wgpu::Color {
                                    r: bg_r,
                                    g: bg_g,
                                    b: bg_b,
                                    a: 1.0,
                                }),
                                store: wgpu::StoreOp::Store,
                            },
                        })],
                        depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                            view: depth_view,
                            depth_ops: Some(wgpu::Operations {
                                load: wgpu::LoadOp::Clear(1.0),
                                store: wgpu::StoreOp::Store,
                            }),
                            stencil_ops: None,
                        }),
                        occlusion_query_set: None,
                        timestamp_writes: None,
                        multiview_mask: None,
                    });
                    pass.set_bind_group(0, &self.model_bg, &[]);
                    if show_grid && self.grid_vert_count >= 2 {
                        pass.set_pipeline(&self.grid_pipeline);
                        pass.set_vertex_buffer(0, self.grid_vbuf.slice(..));
                        pass.draw(0..self.grid_vert_count, 0..1);
                    }
                    pass.set_vertex_buffer(0, self.model_vbuf.slice(..));
                    if shading == ShadingMode::Wireframe {
                        pass.set_pipeline(&self.model_wire_pipeline);
                        if let Some(mat) = self.model_materials.first() {
                            pass.set_bind_group(1, &mat.bind_group, &[]);
                        }
                        pass.set_index_buffer(self.model_wbuf.slice(..), wgpu::IndexFormat::Uint32);
                        pass.draw_indexed(0..self.model_wire_count, 0, 0..1);
                    } else {
                        // Pass 1: Opaque & alpha-masked meshes
                        pass.set_pipeline(&self.model_lit_pipeline);
                        pass.set_index_buffer(self.model_ibuf.slice(..), wgpu::IndexFormat::Uint32);
                        for batch in &self.model_batches {
                            let mat = self
                                .model_materials
                                .get(batch.material_index)
                                .or_else(|| self.model_materials.first());
                            if let Some(mat) = mat.filter(|m| !m.alpha_blend) {
                                pass.set_bind_group(1, &mat.bind_group, &[]);
                                pass.draw_indexed(
                                    batch.index_start..(batch.index_start + batch.index_count),
                                    0,
                                    0..1,
                                );
                            }
                        }
                        // Pass 2: Alpha-blended glass / translucent meshes (e.g., *_Glass)
                        pass.set_pipeline(&self.model_blend_pipeline);
                        for batch in &self.model_batches {
                            let mat = self
                                .model_materials
                                .get(batch.material_index)
                                .or_else(|| self.model_materials.first());
                            if let Some(mat) = mat.filter(|m| m.alpha_blend) {
                                pass.set_bind_group(1, &mat.bind_group, &[]);
                                pass.draw_indexed(
                                    batch.index_start..(batch.index_start + batch.index_count),
                                    0,
                                    0..1,
                                );
                            }
                        }
                    }
                }

                // Optional wire-on-shaded overlay pass
                if wireframe_overlay
                    && shading != ShadingMode::Wireframe
                    && self.model_wire_count > 0
                {
                    let wire_uniforms = ModelUniforms {
                        mvp,
                        view_mat,
                        camera_pos: [eye[0], eye[1], eye[2], 1.0],
                        mode_and_pad: [shading.shader_index(), lighting.shader_index(), 1, 0],
                    };
                    self.queue.write_buffer(
                        &self.model_wire_uniform_buf,
                        0,
                        bytemuck::bytes_of(&wire_uniforms),
                    );
                    let mut wpass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                        label: Some("model-wire-overlay-pass"),
                        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                            view: color_view,
                            depth_slice: None,
                            resolve_target: None,
                            ops: wgpu::Operations {
                                load: wgpu::LoadOp::Load,
                                store: wgpu::StoreOp::Store,
                            },
                        })],
                        depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                            view: depth_view,
                            depth_ops: Some(wgpu::Operations {
                                load: wgpu::LoadOp::Load,
                                store: wgpu::StoreOp::Store,
                            }),
                            stencil_ops: None,
                        }),
                        occlusion_query_set: None,
                        timestamp_writes: None,
                        multiview_mask: None,
                    });
                    wpass.set_bind_group(0, &self.model_wire_bind_group, &[]);
                    wpass.set_pipeline(&self.model_wire_overlay_pipeline);
                    if let Some(mat) = self.model_materials.first() {
                        wpass.set_bind_group(1, &mat.bind_group, &[]);
                    }
                    wpass.set_vertex_buffer(0, self.model_vbuf.slice(..));
                    wpass.set_index_buffer(self.model_wbuf.slice(..), wgpu::IndexFormat::Uint32);
                    wpass.draw_indexed(0..self.model_wire_count, 0, 0..1);
                }

                // Optional native wgpu Reference Ghost / Split / Diff overlay pass
                if ref_overlay.enabled {
                    if let Some(ref_bg) = &self.ref_overlay_bg {
                        let ref_u = RefOverlayUniforms {
                            params: [
                                ref_overlay.opacity,
                                ref_overlay.split_x,
                                aspect,
                                self.ref_overlay_aspect,
                            ],
                            mode_and_pad: [ref_overlay.blend_mode.shader_index(), 0, 0, 0],
                        };
                        self.queue.write_buffer(
                            &self.ref_overlay_uniform_buf,
                            0,
                            bytemuck::bytes_of(&ref_u),
                        );
                        let mut rpass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                            label: Some("ref-overlay-pass"),
                            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                                view: color_view,
                                depth_slice: None,
                                resolve_target: None,
                                ops: wgpu::Operations {
                                    load: wgpu::LoadOp::Load,
                                    store: wgpu::StoreOp::Store,
                                },
                            })],
                            depth_stencil_attachment: None,
                            occlusion_query_set: None,
                            timestamp_writes: None,
                            multiview_mask: None,
                        });
                        rpass.set_pipeline(&self.ref_overlay_pipeline);
                        rpass.set_bind_group(0, ref_bg, &[]);
                        rpass.draw(0..3, 0..1);
                    }
                }
            }
            GpuMode::Compute => {
                let vis = VisUniforms {
                    resolution: [width as f32, height as f32],
                    len: COMPUTE_BUFFER_LEN as u32,
                    _pad: 0,
                };
                self.queue
                    .write_buffer(&self.vis_uniform_buf, 0, bytemuck::bytes_of(&vis));

                let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("compute-vis-pass"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: color_view,
                        depth_slice: None,
                        resolve_target: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Clear(wgpu::Color {
                                r: 0.09,
                                g: 0.10,
                                b: 0.14,
                                a: 1.0,
                            }),
                            store: wgpu::StoreOp::Store,
                        },
                    })],
                    depth_stencil_attachment: None,
                    occlusion_query_set: None,
                    timestamp_writes: None,
                    multiview_mask: None,
                });
                pass.set_pipeline(&self.vis_pipeline);
                pass.set_bind_group(0, &self.vis_bg, &[]);
                pass.draw(0..3, 0..1);
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn render_frame(
        &mut self,
        mode: GpuMode,
        shading: ShadingMode,
        wireframe_overlay: bool,
        lighting: LightingPreset,
        show_grid: bool,
        ref_overlay: RefOverlayConfig,
        elapsed: f32,
        frame: u32,
        mouse: [f32; 4],
        camera: OrbitCamera,
    ) {
        let surface_tex = match self.surface.get_current_texture() {
            wgpu::CurrentSurfaceTexture::Success(tex)
            | wgpu::CurrentSurfaceTexture::Suboptimal(tex) => tex,
            wgpu::CurrentSurfaceTexture::Outdated | wgpu::CurrentSurfaceTexture::Lost => {
                self.surface.configure(&self.device, &self.config);
                return;
            }
            wgpu::CurrentSurfaceTexture::Timeout
            | wgpu::CurrentSurfaceTexture::Occluded
            | wgpu::CurrentSurfaceTexture::Validation => return,
        };
        let view = surface_tex
            .texture
            .create_view(&wgpu::TextureViewDescriptor::default());

        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("viewport-render-enc"),
            });

        self.encode_scene_pass(
            &mut encoder,
            &view,
            &self.depth_view,
            self.config.width,
            self.config.height,
            mode,
            shading,
            wireframe_overlay,
            lighting,
            show_grid,
            ref_overlay,
            elapsed,
            frame,
            mouse,
            camera,
        );

        self.queue.submit(Some(encoder.finish()));
        self.queue.present(surface_tex);
    }

    #[allow(clippy::too_many_arguments)]
    fn capture_snapshot_png(
        &mut self,
        dest: &Path,
        mode: GpuMode,
        shading: ShadingMode,
        wireframe_overlay: bool,
        lighting: LightingPreset,
        show_grid: bool,
        ref_overlay: RefOverlayConfig,
        elapsed: f32,
        frame: u32,
        mouse: [f32; 4],
        camera: OrbitCamera,
    ) -> Result<PathBuf, String> {
        let width = self.config.width.max(16);
        let height = self.config.height.max(16);
        let padded_bpr = align_to_256(width * 4);
        let buf_size = (padded_bpr as u64) * (height as u64);

        let offscreen = self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("snapshot-target"),
            size: wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: self.config.format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let color_view = offscreen.create_view(&wgpu::TextureViewDescriptor::default());
        let readback = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("snapshot-readback"),
            size: buf_size,
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });

        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("snapshot-enc"),
            });
        self.encode_scene_pass(
            &mut encoder,
            &color_view,
            &self.depth_view,
            width,
            height,
            mode,
            shading,
            wireframe_overlay,
            lighting,
            show_grid,
            ref_overlay,
            elapsed,
            frame,
            mouse,
            camera,
        );
        encoder.copy_texture_to_buffer(
            offscreen.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &readback,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(padded_bpr),
                    rows_per_image: Some(height),
                },
            },
            wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
        );
        self.queue.submit(Some(encoder.finish()));

        let slice = readback.slice(..);
        let (tx, rx) = std::sync::mpsc::channel();
        slice.map_async(wgpu::MapMode::Read, move |res| {
            let _ = tx.send(res);
        });
        let _ = self.device.poll(wgpu::PollType::wait_indefinitely());
        rx.recv()
            .map_err(|_| "Snapshot readback channel closed.".to_owned())?
            .map_err(|e| format!("Snapshot buffer map failed: {e}"))?;

        let mapped = slice
            .get_mapped_range()
            .map_err(|e| format!("Snapshot range read failed: {e}"))?;
        let mut pixels = strip_row_padding(&mapped, width, height, padded_bpr);
        drop(mapped);
        readback.unmap();

        // Convert BGRA swapchain format to RGBA for PNG encoding.
        if matches!(
            self.config.format,
            wgpu::TextureFormat::Bgra8Unorm | wgpu::TextureFormat::Bgra8UnormSrgb
        ) {
            for px in pixels.as_chunks_mut::<4>().0 {
                px.swap(0, 2);
            }
        }

        if let Some(parent) = dest.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        image::save_buffer(dest, &pixels, width, height, image::ColorType::Rgba8)
            .map_err(|e| format!("Failed saving PNG snapshot: {e}"))?;
        Ok(dest.to_path_buf())
    }
}

#[cfg(windows)]
fn create_rgba_texture(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    label: &str,
    width: u32,
    height: u32,
    rgba: &[u8],
    format: wgpu::TextureFormat,
) -> (wgpu::Texture, wgpu::TextureView) {
    let tex = device.create_texture(&wgpu::TextureDescriptor {
        label: Some(label),
        size: wgpu::Extent3d {
            width: width.max(1),
            height: height.max(1),
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    });
    queue.write_texture(
        tex.as_image_copy(),
        rgba,
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(width.max(1) * 4),
            rows_per_image: Some(height.max(1)),
        },
        wgpu::Extent3d {
            width: width.max(1),
            height: height.max(1),
            depth_or_array_layers: 1,
        },
    );
    let view = tex.create_view(&wgpu::TextureViewDescriptor::default());
    (tex, view)
}

#[cfg(windows)]
#[allow(clippy::too_many_arguments)]
fn build_gpu_materials(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    bgl: &wgpu::BindGroupLayout,
    sampler: &wgpu::Sampler,
    fallback_white: &wgpu::TextureView,
    fallback_mr: &wgpu::TextureView,
    fallback_normal: &wgpu::TextureView,
    fallback_black: &wgpu::TextureView,
    materials: &[LoadedMaterial],
) -> Vec<GpuMaterial> {
    let source_mats: &[LoadedMaterial] = if materials.is_empty() { &[] } else { materials };
    let mut out = Vec::with_capacity(source_mats.len().max(1));
    let iter_mats: Vec<LoadedMaterial> = if source_mats.is_empty() {
        vec![LoadedMaterial::default()]
    } else {
        source_mats.to_vec()
    };

    for mat in iter_mats {
        let mut owned_textures = Vec::new();
        let base_view_owned = mat.base_color_tex.as_ref().map(|t| {
            let (tex, view) = create_rgba_texture(
                device,
                queue,
                "pbr-albedo",
                t.width,
                t.height,
                &t.rgba,
                wgpu::TextureFormat::Rgba8UnormSrgb,
            );
            owned_textures.push(tex);
            view
        });
        let mr_view_owned = mat.mr_tex.as_ref().map(|t| {
            let (tex, view) = create_rgba_texture(
                device,
                queue,
                "pbr-mr",
                t.width,
                t.height,
                &t.rgba,
                wgpu::TextureFormat::Rgba8Unorm,
            );
            owned_textures.push(tex);
            view
        });
        let normal_view_owned = mat.normal_tex.as_ref().map(|t| {
            let (tex, view) = create_rgba_texture(
                device,
                queue,
                "pbr-normal",
                t.width,
                t.height,
                &t.rgba,
                wgpu::TextureFormat::Rgba8Unorm,
            );
            owned_textures.push(tex);
            view
        });
        let ao_view_owned = mat.ao_tex.as_ref().map(|t| {
            let (tex, view) = create_rgba_texture(
                device,
                queue,
                "pbr-ao",
                t.width,
                t.height,
                &t.rgba,
                wgpu::TextureFormat::Rgba8Unorm,
            );
            owned_textures.push(tex);
            view
        });
        let emissive_view_owned = mat.emissive_tex.as_ref().map(|t| {
            let (tex, view) = create_rgba_texture(
                device,
                queue,
                "pbr-emissive",
                t.width,
                t.height,
                &t.rgba,
                wgpu::TextureFormat::Rgba8UnormSrgb,
            );
            owned_textures.push(tex);
            view
        });

        let has_emissive_factor = mat.emissive_factor.iter().any(|&v| v > 0.001);
        let uniforms = MaterialUniforms {
            base_color: mat.base_color_factor,
            pbr_params: [
                mat.metallic_factor,
                mat.roughness_factor,
                if normal_view_owned.is_some() {
                    mat.normal_scale.max(0.01)
                } else {
                    0.0
                },
                if ao_view_owned.is_some() {
                    mat.ao_strength
                } else {
                    0.0
                },
            ],
            emissive_and_alpha: [
                mat.emissive_factor[0],
                mat.emissive_factor[1],
                mat.emissive_factor[2],
                mat.alpha_cutoff,
            ],
        };
        let uniform_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("material-uniforms"),
            size: std::mem::size_of::<MaterialUniforms>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        queue.write_buffer(&uniform_buf, 0, bytemuck::bytes_of(&uniforms));

        let emissive_fallback = if has_emissive_factor {
            fallback_white
        } else {
            fallback_black
        };

        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("material-bg"),
            layout: bgl,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: uniform_buf.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(
                        base_view_owned.as_ref().unwrap_or(fallback_white),
                    ),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::TextureView(
                        mr_view_owned.as_ref().unwrap_or(fallback_mr),
                    ),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: wgpu::BindingResource::TextureView(
                        normal_view_owned.as_ref().unwrap_or(fallback_normal),
                    ),
                },
                wgpu::BindGroupEntry {
                    binding: 4,
                    resource: wgpu::BindingResource::Sampler(sampler),
                },
                wgpu::BindGroupEntry {
                    binding: 5,
                    resource: wgpu::BindingResource::TextureView(
                        ao_view_owned.as_ref().unwrap_or(fallback_mr),
                    ),
                },
                wgpu::BindGroupEntry {
                    binding: 6,
                    resource: wgpu::BindingResource::TextureView(
                        emissive_view_owned.as_ref().unwrap_or(emissive_fallback),
                    ),
                },
            ],
        });

        out.push(GpuMaterial {
            _uniform_buf: uniform_buf,
            _textures: owned_textures,
            bind_group,
            alpha_blend: mat.alpha_blend,
        });
    }
    out
}

#[cfg(windows)]
fn create_depth_view(device: &wgpu::Device, width: u32, height: u32) -> wgpu::TextureView {
    let tex = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("model-depth"),
        size: wgpu::Extent3d {
            width: width.max(16),
            height: height.max(16),
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Depth32Float,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
        view_formats: &[],
    });
    tex.create_view(&wgpu::TextureViewDescriptor::default())
}

#[cfg(windows)]
#[allow(clippy::too_many_arguments)]
fn create_model_pipeline(
    device: &wgpu::Device,
    layout: &wgpu::PipelineLayout,
    module: &wgpu::ShaderModule,
    vertex_layout: &wgpu::VertexBufferLayout<'_>,
    format: wgpu::TextureFormat,
    topology: wgpu::PrimitiveTopology,
    blend: wgpu::BlendState,
    depth_write: bool,
    depth_compare: wgpu::CompareFunction,
) -> wgpu::RenderPipeline {
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("velum-model-pipeline"),
        layout: Some(layout),
        vertex: wgpu::VertexState {
            module,
            entry_point: Some("vs_model"),
            buffers: &[Some(vertex_layout.clone())],
            compilation_options: Default::default(),
        },
        fragment: Some(wgpu::FragmentState {
            module,
            entry_point: Some("fs_model"),
            targets: &[Some(wgpu::ColorTargetState {
                format,
                blend: Some(blend),
                write_mask: wgpu::ColorWrites::ALL,
            })],
            compilation_options: Default::default(),
        }),
        primitive: wgpu::PrimitiveState {
            topology,
            front_face: wgpu::FrontFace::Ccw,
            cull_mode: None,
            ..Default::default()
        },
        depth_stencil: Some(wgpu::DepthStencilState {
            format: wgpu::TextureFormat::Depth32Float,
            depth_write_enabled: Some(depth_write),
            depth_compare: Some(depth_compare),
            stencil: wgpu::StencilState::default(),
            bias: wgpu::DepthBiasState::default(),
        }),
        multisample: wgpu::MultisampleState::default(),
        multiview_mask: None,
        cache: None,
    })
}

#[cfg(windows)]
fn create_model_buffers(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    model: &LoadedModel,
) -> (
    wgpu::Buffer,
    wgpu::Buffer,
    wgpu::Buffer,
    u32,
    wgpu::Buffer,
    u32,
) {
    let vbytes = bytemuck::cast_slice(&model.vertices);
    let ibytes = bytemuck::cast_slice(&model.indices);
    let wbytes = bytemuck::cast_slice(&model.wire_indices);

    let vbuf = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("model-vbuf"),
        size: vbytes.len().max(16) as u64,
        usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    queue.write_buffer(&vbuf, 0, vbytes);

    let ibuf = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("model-ibuf"),
        size: ibytes.len().max(16) as u64,
        usage: wgpu::BufferUsages::INDEX | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    queue.write_buffer(&ibuf, 0, ibytes);

    let wbuf = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("model-wbuf"),
        size: wbytes.len().max(16) as u64,
        usage: wgpu::BufferUsages::INDEX | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    queue.write_buffer(&wbuf, 0, wbytes);

    let grid_verts = build_ground_grid(model.center, model.stats.bbox_min[1], model.radius);
    let gbytes = bytemuck::cast_slice(&grid_verts);
    let gbuf = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("grid-vbuf"),
        size: gbytes.len().max(16) as u64,
        usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    queue.write_buffer(&gbuf, 0, gbytes);

    (
        vbuf,
        ibuf,
        wbuf,
        model.wire_indices.len() as u32,
        gbuf,
        grid_verts.len() as u32,
    )
}

// ============================================================================
// Native Win32 Child HWND + Mouse Input (Orbit / Pan / Zoom / Shader Mouse)
// ============================================================================

#[cfg(windows)]
fn register_viewport_class() -> Result<(), String> {
    use std::sync::OnceLock;
    use windows::core::w;
    use windows::Win32::Graphics::Gdi::HBRUSH;
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::WindowsAndMessaging::{
        LoadCursorW, RegisterClassExW, CS_HREDRAW, CS_OWNDC, CS_VREDRAW, IDC_ARROW, WNDCLASSEXW,
    };

    static REGISTERED: OnceLock<Result<(), String>> = OnceLock::new();
    REGISTERED
        .get_or_init(|| unsafe {
            let hinst =
                GetModuleHandleW(None).map_err(|e| format!("GetModuleHandleW failed: {e}"))?;
            let wc = WNDCLASSEXW {
                cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                style: CS_HREDRAW | CS_VREDRAW | CS_OWNDC,
                lpfnWndProc: Some(viewport_wnd_proc),
                hInstance: hinst.into(),
                hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
                hbrBackground: HBRUSH::default(),
                lpszClassName: w!("VelumGpuViewportClass"),
                ..Default::default()
            };
            let atom = RegisterClassExW(&wc);
            if atom == 0 {
                return Err("RegisterClassExW(VelumGpuViewportClass) failed.".into());
            }
            Ok(())
        })
        .clone()
}

#[cfg(windows)]
fn create_child_hwnd(parent: isize, x: i32, y: i32, w: i32, h: i32) -> Result<isize, String> {
    use windows::core::w;
    use windows::Win32::Foundation::HWND;
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, WINDOW_EX_STYLE, WS_CHILD, WS_CLIPCHILDREN, WS_CLIPSIBLINGS, WS_VISIBLE,
    };

    register_viewport_class()?;
    unsafe {
        let hinst = GetModuleHandleW(None).map_err(|e| format!("GetModuleHandleW failed: {e}"))?;
        let hwnd = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("VelumGpuViewportClass"),
            w!(""),
            WS_CHILD | WS_VISIBLE | WS_CLIPSIBLINGS | WS_CLIPCHILDREN,
            x,
            y,
            w,
            h,
            Some(HWND(parent as *mut _)),
            None,
            Some(hinst.into()),
            None,
        )
        .map_err(|e| format!("CreateWindowExW failed for GPU viewport: {e}"))?;
        Ok(hwnd.0 as isize)
    }
}

#[cfg(windows)]
fn move_child_hwnd(hwnd: isize, x: i32, y: i32, w: i32, h: i32) {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::UI::WindowsAndMessaging::MoveWindow;
    unsafe {
        let _ = MoveWindow(HWND(hwnd as *mut _), x, y, w, h, false);
    }
}

#[cfg(windows)]
fn show_child_hwnd(hwnd: isize, show: bool) {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::UI::WindowsAndMessaging::{ShowWindow, SW_HIDE, SW_SHOWNA};
    unsafe {
        let _ = ShowWindow(HWND(hwnd as *mut _), if show { SW_SHOWNA } else { SW_HIDE });
    }
}

#[cfg(windows)]
fn destroy_child_hwnd(hwnd: isize) {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::UI::WindowsAndMessaging::DestroyWindow;
    unsafe {
        let _ = DestroyWindow(HWND(hwnd as *mut _));
    }
}

#[cfg(windows)]
unsafe extern "system" fn viewport_wnd_proc(
    hwnd: windows::Win32::Foundation::HWND,
    msg: u32,
    wparam: windows::Win32::Foundation::WPARAM,
    lparam: windows::Win32::Foundation::LPARAM,
) -> windows::Win32::Foundation::LRESULT {
    use windows::Win32::Foundation::LRESULT;
    use windows::Win32::UI::Input::KeyboardAndMouse::{ReleaseCapture, SetCapture};
    use windows::Win32::UI::WindowsAndMessaging::{
        DefWindowProcW, WM_CAPTURECHANGED, WM_ERASEBKGND, WM_LBUTTONDOWN, WM_LBUTTONUP,
        WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_RBUTTONDOWN, WM_RBUTTONUP,
    };

    if msg == WM_ERASEBKGND {
        return LRESULT(1);
    }

    let key = hwnd.0 as isize;
    let shared = HWND_REGISTRY.lock().ok().and_then(|r| r.get(&key).cloned());
    if let Some(shared) = shared {
        let x = (lparam.0 & 0xffff) as i16 as f32;
        let y = ((lparam.0 >> 16) & 0xffff) as i16 as f32;

        match msg {
            WM_LBUTTONDOWN => {
                SetCapture(hwnd);
                if let Ok(mut st) = shared.state.lock() {
                    st.mouse_down = true;
                    st.mouse_xy = [x, y];
                    st.last_mouse = Some([x, y]);
                    st.redraw_dirty = true;
                }
                shared.notify();
                return LRESULT(0);
            }
            WM_LBUTTONUP => {
                let _ = ReleaseCapture();
                if let Ok(mut st) = shared.state.lock() {
                    st.mouse_down = false;
                    st.last_mouse = None;
                    st.redraw_dirty = true;
                }
                shared.notify();
                return LRESULT(0);
            }
            WM_RBUTTONDOWN => {
                SetCapture(hwnd);
                if let Ok(mut st) = shared.state.lock() {
                    st.mouse_right_down = true;
                    st.last_mouse = Some([x, y]);
                }
                return LRESULT(0);
            }
            WM_RBUTTONUP => {
                let _ = ReleaseCapture();
                if let Ok(mut st) = shared.state.lock() {
                    st.mouse_right_down = false;
                    st.last_mouse = None;
                }
                return LRESULT(0);
            }
            WM_CAPTURECHANGED => {
                let mut changed = false;
                if let Ok(mut st) = shared.state.lock() {
                    if st.mouse_down || st.mouse_right_down || st.last_mouse.is_some() {
                        st.mouse_down = false;
                        st.mouse_right_down = false;
                        st.last_mouse = None;
                        st.redraw_dirty = true;
                        changed = true;
                    }
                }
                if changed {
                    shared.notify();
                }
                return LRESULT(0);
            }
            WM_MOUSEMOVE => {
                if let Ok(mut st) = shared.state.lock() {
                    st.mouse_xy = [x, y];
                    if let Some([lx, ly]) = st.last_mouse {
                        let dx = x - lx;
                        let dy = y - ly;
                        if st.mode == GpuMode::Model {
                            if st.mouse_down {
                                st.camera.yaw -= dx * 0.008;
                                st.camera.pitch = (st.camera.pitch + dy * 0.008).clamp(-1.48, 1.48);
                                st.redraw_dirty = true;
                            } else if st.mouse_right_down {
                                let pan_scale = st.camera.distance * 0.0018;
                                let right = [st.camera.yaw.cos(), 0.0, -st.camera.yaw.sin()];
                                st.camera.target[0] -= right[0] * dx * pan_scale;
                                st.camera.target[2] -= right[2] * dx * pan_scale;
                                st.camera.target[1] += dy * pan_scale;
                                st.redraw_dirty = true;
                            }
                        } else if st.mouse_down {
                            st.redraw_dirty = true;
                        }
                        st.last_mouse = Some([x, y]);
                    }
                }
                shared.notify();
                return LRESULT(0);
            }
            WM_MOUSEWHEEL => {
                let delta = ((wparam.0 >> 16) as i16) as f32 / 120.0;
                if let Ok(mut st) = shared.state.lock() {
                    if st.mode == GpuMode::Model {
                        let factor = (1.0 - delta * 0.12).clamp(0.5, 1.8);
                        st.camera.distance = (st.camera.distance * factor).clamp(0.1, 5000.0);
                        st.redraw_dirty = true;
                    }
                }
                shared.notify();
                return LRESULT(0);
            }
            _ => {}
        }
    }

    DefWindowProcW(hwnd, msg, wparam, lparam)
}

// ============================================================================
// Minimal Column-Major 3D Linear Algebra Helpers (Zero Extra Crate)
// ============================================================================

fn mat4_identity() -> [[f32; 4]; 4] {
    [
        [1.0, 0.0, 0.0, 0.0],
        [0.0, 1.0, 0.0, 0.0],
        [0.0, 0.0, 1.0, 0.0],
        [0.0, 0.0, 0.0, 1.0],
    ]
}

fn mat4_mul(a: &[[f32; 4]; 4], b: &[[f32; 4]; 4]) -> [[f32; 4]; 4] {
    let mut out = [[0.0f32; 4]; 4];
    for c in 0..4 {
        for r in 0..4 {
            out[c][r] =
                a[0][r] * b[c][0] + a[1][r] * b[c][1] + a[2][r] * b[c][2] + a[3][r] * b[c][3];
        }
    }
    out
}

fn transform_point(m: &[[f32; 4]; 4], p: [f32; 3]) -> [f32; 3] {
    [
        m[0][0] * p[0] + m[1][0] * p[1] + m[2][0] * p[2] + m[3][0],
        m[0][1] * p[0] + m[1][1] * p[1] + m[2][1] * p[2] + m[3][1],
        m[0][2] * p[0] + m[1][2] * p[1] + m[2][2] * p[2] + m[3][2],
    ]
}

fn transform_normal(m: &[[f32; 4]; 4], n: [f32; 3]) -> [f32; 3] {
    normalize3([
        m[0][0] * n[0] + m[1][0] * n[1] + m[2][0] * n[2],
        m[0][1] * n[0] + m[1][1] * n[1] + m[2][1] * n[2],
        m[0][2] * n[0] + m[1][2] * n[1] + m[2][2] * n[2],
    ])
}

fn dot3(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn cross3(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

fn normalize3(v: [f32; 3]) -> [f32; 3] {
    let len = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
    if len > 1e-6 {
        [v[0] / len, v[1] / len, v[2] / len]
    } else {
        [0.0, 1.0, 0.0]
    }
}

fn mat4_look_at(eye: [f32; 3], target: [f32; 3], up: [f32; 3]) -> [[f32; 4]; 4] {
    let f = normalize3([target[0] - eye[0], target[1] - eye[1], target[2] - eye[2]]);
    let s = normalize3(cross3(f, up));
    let u = cross3(s, f);
    [
        [s[0], u[0], -f[0], 0.0],
        [s[1], u[1], -f[1], 0.0],
        [s[2], u[2], -f[2], 0.0],
        [-dot3(s, eye), -dot3(u, eye), dot3(f, eye), 1.0],
    ]
}

/// Right-handed perspective projection mapped to WebGPU's `[0, 1]` NDC depth range.
fn mat4_perspective(fov_y_rad: f32, aspect: f32, near: f32, far: f32) -> [[f32; 4]; 4] {
    let f = 1.0 / (fov_y_rad * 0.5).tan();
    let nf = 1.0 / (near - far);
    [
        [f / aspect, 0.0, 0.0, 0.0],
        [0.0, f, 0.0, 0.0],
        [0.0, 0.0, far * nf, -1.0],
        [0.0, 0.0, near * far * nf, 0.0],
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_wgsl_and_3d_model_extensions() {
        assert!(is_wgsl_path(Path::new("shaders/plasma.wgsl")));
        assert!(is_wgsl_path(Path::new("shader.wesl")));
        assert!(is_wgsl_path(Path::new("COMPUTE.WGSL")));
        assert!(!is_wgsl_path(Path::new("main.rs")));

        assert!(is_model_path(Path::new("assets/chair.glb")));
        assert!(is_model_path(Path::new("scene.gltf")));
        assert!(is_model_path(Path::new("mesh.OBJ")));
        assert!(!is_model_path(Path::new("texture.png")));
    }

    #[test]
    fn classifies_fragment_vs_compute_and_wraps_fragment_snippets() {
        assert_eq!(detect_wgsl_kind(DEFAULT_DEMO_SHADER), WgslKind::Fragment);
        assert_eq!(detect_wgsl_kind(DEFAULT_COMPUTE_SHADER), WgslKind::Compute);

        let (wrapped, vs, fs) = prepare_fragment_wgsl(DEFAULT_DEMO_SHADER);
        assert_eq!(vs, "vs_main");
        assert_eq!(fs, "fs_main");
        assert!(wrapped.contains("struct Uniforms"));
        assert!(wrapped.contains("@vertex"));

        let full = "@vertex fn my_vs() -> @builtin(position) vec4<f32> { return vec4<f32>(0.0); }\n@fragment fn my_fs() -> @location(0) vec4<f32> { return vec4<f32>(1.0); }";
        let (unchanged, vs2, fs2) = prepare_fragment_wgsl(full);
        assert_eq!(unchanged, full);
        assert_eq!(vs2, "my_vs");
        assert_eq!(fs2, "my_fs");
    }

    #[test]
    fn loads_obj_mesh_with_mtl_texture_batches_and_normals() {
        let dir = std::env::temp_dir().join(format!("velum-gpu-obj-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let tex_path = dir.join("albedo.png");
        let mtl_path = dir.join("mesh.mtl");
        let obj_path = dir.join("mesh.obj");

        image::save_buffer(
            &tex_path,
            &[
                255u8, 0, 128, 255, 0, 255, 64, 255, 10, 20, 30, 255, 40, 50, 60, 255,
            ],
            2,
            2,
            image::ColorType::Rgba8,
        )
        .unwrap();
        std::fs::write(
            &mtl_path,
            "newmtl MatA\nKd 0.8 0.6 0.4\nmap_Kd albedo.png\n",
        )
        .unwrap();
        std::fs::write(
            &obj_path,
            "mtllib mesh.mtl\nusemtl MatA\nv 0 0 0\nv 2 0 0\nv 0 3 0\nvt 0 0\nvt 1 0\nvt 0 1\nf 1/1 2/2 3/3\n",
        )
        .unwrap();

        let loaded = load_3d_model(&obj_path).expect("OBJ with MTL texture should load");
        let _ = std::fs::remove_dir_all(&dir);

        assert_eq!(loaded.stats.vertices, 3);
        assert_eq!(loaded.stats.triangles, 1);
        assert_eq!(loaded.stats.textures, 1);
        assert_eq!(loaded.batches.len(), 1);
        assert!(loaded.materials[0].base_color_tex.is_some());
        assert_eq!(loaded.wire_indices.len(), 6);
        assert!((loaded.stats.dimensions()[0] - 2.0).abs() < 1e-4);
        assert!((loaded.stats.dimensions()[1] - 3.0).abs() < 1e-4);
        assert!(loaded.vertices[0].normal[2] > 0.99);
    }

    #[test]
    fn aligns_and_unpacks_gpu_snapshot_row_padding() {
        assert_eq!(align_to_256(4), 256);
        assert_eq!(align_to_256(256), 256);
        assert_eq!(align_to_256(260), 512);

        let padded_bpr = align_to_256(8); // 2 pixels * 4 bytes = 8, padded to 256
        let mut padded = vec![0u8; (padded_bpr * 2) as usize];
        padded[0..8].copy_from_slice(&[1, 2, 3, 4, 5, 6, 7, 8]);
        padded[256..264].copy_from_slice(&[9, 10, 11, 12, 13, 14, 15, 16]);
        let unpacked = strip_row_padding(&padded, 2, 2, padded_bpr);
        assert_eq!(
            unpacked,
            vec![1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16]
        );
    }

    #[test]
    fn formats_compute_readback_buffer_preview() {
        let rb = ComputeReadback {
            dispatch_count: 1,
            workgroups: 4,
            elapsed_ms: 0.42,
            values: vec![0.0, 0.5, 1.0, 0.25],
        };
        let lines = rb.preview_lines();
        assert_eq!(lines.len(), 1);
        assert!(lines[0].contains("[00] 0.0000"));
        assert!(lines[0].contains("[02] 1.0000 (0x3f800000)"));
    }

    #[test]
    fn maps_lighting_and_camera_presets() {
        assert_eq!(LightingPreset::Studio.shader_index(), 0);
        assert_eq!(LightingPreset::Outdoor.shader_index(), 1);
        assert_eq!(LightingPreset::Rim.shader_index(), 2);
        assert_eq!(LightingPreset::Clay.shader_index(), 3);
        let mut cam = OrbitCamera::for_bounds([0.0, 0.0, 0.0], 2.0);
        cam.apply_preset(CameraPreset::Top);
        assert!(cam.pitch > 1.3);
        cam.apply_preset(CameraPreset::Back);
        assert!((cam.yaw - std::f32::consts::PI).abs() < 1e-4);
    }

    #[test]
    fn computes_orthogonal_uv_tangents_and_forge_viewport_modes() {
        let positions = [
            [0.0, 0.0, 0.0],
            [1.0, 0.0, 0.0],
            [1.0, 1.0, 0.0],
            [0.0, 1.0, 0.0],
        ];
        let normals = [[0.0, 0.0, 1.0]; 4];
        let uvs = [[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]];
        let indices = [0u32, 1, 2, 0, 2, 3];
        let tangents = compute_tangents(&positions, &normals, &uvs, &indices);
        assert_eq!(tangents.len(), 4);
        for t in tangents {
            assert!((t[0] - 1.0).abs() < 1e-4, "expected +X tangent, got {t:?}");
            assert!(t[1].abs() < 1e-4 && t[2].abs() < 1e-4);
            assert!(t[3].abs() > 0.99);
        }

        // Verify all 6 Forge shading modes have distinct contiguous indices
        let mut seen = Vec::new();
        for mode in ShadingMode::ALL {
            seen.push(mode.shader_index());
        }
        seen.sort_unstable();
        assert_eq!(seen, vec![0, 1, 2, 3, 4, 5]);

        // Verify reference overlay modes & lens focal length conversion
        assert_eq!(RefBlendMode::Ghost.next(), RefBlendMode::Split);
        assert_eq!(RefBlendMode::Split.next(), RefBlendMode::Diff);
        assert_eq!(RefBlendMode::Diff.next(), RefBlendMode::Ghost);
        assert_eq!(RefBlendMode::Ghost.shader_index(), 0);
        assert_eq!(RefBlendMode::Split.shader_index(), 1);
        assert_eq!(RefBlendMode::Diff.shader_index(), 2);

        let mut cam = OrbitCamera::for_bounds([0.0, 0.0, 0.0], 2.0);
        cam.set_lens_mm(50.0);
        assert!((cam.fov_deg - 27.0).abs() < 1.0);
        cam.set_lens_mm(35.0);
        assert!(cam.fov_deg > 35.0);
        cam.set_lens_mm(85.0);
        assert!(cam.fov_deg < 20.0);
    }

    #[test]
    fn gltf_image_to_rgba_handles_zero_dimensions_without_underflow() {
        let zero_img = gltf::image::Data {
            pixels: Vec::new(),
            format: gltf::image::Format::R8G8B8A8,
            width: 0,
            height: 0,
        };
        let tex = gltf_image_to_rgba(&zero_img);
        assert_eq!(tex.width, 1);
        assert_eq!(tex.height, 1);
        assert_eq!(tex.rgba.len(), 4);
    }
}
