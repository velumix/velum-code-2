//! Language catalog and file-to-Tree-sitter detection for the GPUI shell.
//!
//! Maps file extensions, special filenames, and shebang lines onto the
//! canonical language identifiers registered by `gpui-component`'s
//! `tree-sitter-languages` feature, so editors and markdown code blocks share
//! Zed One Dark syntax colors for keywords, functions, types, properties,
//! strings, numbers, comments, and attributes.
use std::collections::HashMap;
use std::path::Path;
use std::sync::{LazyLock, RwLock};

static EXTENSION_FILE_ASSOCIATIONS: LazyLock<RwLock<HashMap<String, String>>> =
    LazyLock::new(|| RwLock::new(HashMap::new()));

/// Registers file extension -> language-id mappings contributed by installed
/// Zed or VS Code extensions. Extensions are lowercased without a leading dot.
pub fn set_extension_associations(pairs: Vec<(String, String)>) {
    if let Ok(mut map) = EXTENSION_FILE_ASSOCIATIONS.write() {
        map.clear();
        for (ext, lang) in pairs {
            let clean = ext.trim().trim_start_matches('.').to_ascii_lowercase();
            let lang_clean = lang.trim().to_ascii_lowercase();
            if !clean.is_empty() && !lang_clean.is_empty() {
                map.insert(clean, lang_clean);
            }
        }
    }
}

use gpui::{rgb, Hsla};
use gpui_component::highlighter::LanguageRegistry;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LanguageSpec {
    /// Canonical identifier expected by `gpui-component`'s highlighter registry.
    pub id: &'static str,
    /// Human-readable label shown in the status bar and language picker.
    pub label: &'static str,
    /// Subtle One Dark accent color for file badges and language indicators.
    pub color: u32,
}

impl LanguageSpec {
    pub fn hsla(self) -> Hsla {
        rgb(self.color).into()
    }
}

pub const PLAIN: LanguageSpec = LanguageSpec {
    id: "text",
    label: "Plain Text",
    color: 0xa9afbc,
};

/// Every language supported by the built-in Tree-sitter grammar bundle,
/// plus Plain Text, ordered for the status-bar language picker.
pub const ALL_LANGUAGES: &[LanguageSpec] = &[
    PLAIN,
    LanguageSpec {
        id: "rust",
        label: "Rust",
        color: 0xd07277,
    },
    LanguageSpec {
        id: "typescript",
        label: "TypeScript",
        color: 0x74ade8,
    },
    LanguageSpec {
        id: "tsx",
        label: "TSX",
        color: 0x74ade8,
    },
    LanguageSpec {
        id: "javascript",
        label: "JavaScript",
        color: 0xdec184,
    },
    LanguageSpec {
        id: "jsdoc",
        label: "JSDoc",
        color: 0x878e98,
    },
    LanguageSpec {
        id: "python",
        label: "Python",
        color: 0x6eb4bf,
    },
    LanguageSpec {
        id: "go",
        label: "Go",
        color: 0x6eb4bf,
    },
    LanguageSpec {
        id: "c",
        label: "C",
        color: 0x73ade9,
    },
    LanguageSpec {
        id: "cpp",
        label: "C++",
        color: 0x73ade9,
    },
    LanguageSpec {
        id: "csharp",
        label: "C#",
        color: 0xb477cf,
    },
    LanguageSpec {
        id: "java",
        label: "Java",
        color: 0xbf956a,
    },
    LanguageSpec {
        id: "kotlin",
        label: "Kotlin",
        color: 0xb477cf,
    },
    LanguageSpec {
        id: "swift",
        label: "Swift",
        color: 0xbf956a,
    },
    LanguageSpec {
        id: "zig",
        label: "Zig",
        color: 0xdec184,
    },
    LanguageSpec {
        id: "luau",
        label: "Luau (Roblox)",
        color: 0x56b6c2,
    },
    LanguageSpec {
        id: "lua",
        label: "Lua",
        color: 0x74ade8,
    },
    LanguageSpec {
        id: "ruby",
        label: "Ruby",
        color: 0xd07277,
    },
    LanguageSpec {
        id: "php",
        label: "PHP",
        color: 0xb477cf,
    },
    LanguageSpec {
        id: "elixir",
        label: "Elixir",
        color: 0xb477cf,
    },
    LanguageSpec {
        id: "scala",
        label: "Scala",
        color: 0xd07277,
    },
    LanguageSpec {
        id: "html",
        label: "HTML",
        color: 0xbf956a,
    },
    LanguageSpec {
        id: "css",
        label: "CSS",
        color: 0x73ade9,
    },
    LanguageSpec {
        id: "astro",
        label: "Astro",
        color: 0xbf956a,
    },
    LanguageSpec {
        id: "svelte",
        label: "Svelte",
        color: 0xd07277,
    },
    LanguageSpec {
        id: "json",
        label: "JSON",
        color: 0xdec184,
    },
    LanguageSpec {
        id: "toml",
        label: "TOML",
        color: 0xbf956a,
    },
    LanguageSpec {
        id: "yaml",
        label: "YAML",
        color: 0xd07277,
    },
    LanguageSpec {
        id: "sql",
        label: "SQL",
        color: 0x6eb4bf,
    },
    LanguageSpec {
        id: "graphql",
        label: "GraphQL",
        color: 0xb477cf,
    },
    LanguageSpec {
        id: "proto",
        label: "Protocol Buffers",
        color: 0x6eb4bf,
    },
    LanguageSpec {
        id: "bash",
        label: "Shell / Bash",
        color: 0xa1c181,
    },
    LanguageSpec {
        id: "cmake",
        label: "CMake",
        color: 0x6eb4bf,
    },
    LanguageSpec {
        id: "make",
        label: "Makefile",
        color: 0xdec184,
    },
    LanguageSpec {
        id: "markdown",
        label: "Markdown",
        color: 0x74ade8,
    },
    LanguageSpec {
        id: "diff",
        label: "Diff",
        color: 0xa1c181,
    },
    LanguageSpec {
        id: "ejs",
        label: "EJS",
        color: 0xdec184,
    },
    LanguageSpec {
        id: "erb",
        label: "ERB",
        color: 0xd07277,
    },
];

/// Looks up a language spec by canonical id or common alias.
pub fn spec_by_id(id: &str) -> LanguageSpec {
    let lower = id.trim().to_ascii_lowercase();
    let canonical = match lower.as_str() {
        "rs" => "rust",
        "ts" => "typescript",
        "js" | "jsx" | "mjs" | "cjs" => "javascript",
        "py" | "pyi" => "python",
        "c++" | "cc" | "cxx" | "hpp" => "cpp",
        "cs" | "c#" => "csharp",
        "kt" | "kts" => "kotlin",
        "rb" => "ruby",
        "ex" | "exs" => "elixir",
        "scss" | "less" => "css",
        "htm" | "xml" | "svg" => "html",
        "jsonc" | "json5" => "json",
        "yml" => "yaml",
        "gql" => "graphql",
        "protobuf" => "proto",
        "sh" | "zsh" | "shell" | "shellscript" => "bash",
        "makefile" => "make",
        "md" | "mdx" => "markdown",
        "patch" => "diff",
        "plain" | "plaintext" | "" => "text",
        other => other,
    };
    ALL_LANGUAGES
        .iter()
        .copied()
        .find(|spec| spec.id == canonical)
        .unwrap_or(PLAIN)
}

/// Detects the syntax language for a file path, optionally inspecting its first
/// line for a `#!` shebang when the filename and extension do not match.
pub fn detect_for_path(path: &Path, first_line: Option<&str>) -> LanguageSpec {
    if let Some(name) = path.file_name().and_then(|n| n.to_str()) {
        if let Some(id) = detect_filename(name) {
            return spec_by_id(id);
        }
    }
    if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
        if let Some(id) = detect_extension(ext) {
            return spec_by_id(id);
        }
        let lower = ext.to_ascii_lowercase();
        if let Ok(map) = EXTENSION_FILE_ASSOCIATIONS.read() {
            if let Some(lang) = map.get(&lower) {
                return spec_by_id(lang);
            }
        }
    }
    if let Some(line) = first_line {
        if let Some(id) = detect_shebang(line) {
            return spec_by_id(id);
        }
    }
    PLAIN
}

fn detect_filename(name: &str) -> Option<&'static str> {
    let lower = name.to_ascii_lowercase();
    match lower.as_str() {
        "cargo.lock"
        | "cargo.toml"
        | "pyproject.toml"
        | "poetry.lock"
        | "rust-toolchain.toml"
        | "rustfmt.toml"
        | "taplo.toml"
        | "rokit.toml"
        | "aftman.toml"
        | "wally.toml"
        | "selene.toml" => Some("toml"),
        "makefile" | "gnumakefile" | "bsdmakefile" => Some("make"),
        "cmakelists.txt" => Some("cmake"),
        ".bashrc" | ".bash_profile" | ".bash_logout" | ".zshrc" | ".zprofile" | ".zshenv"
        | ".profile" | ".env" | ".env.local" | ".env.example" => Some("bash"),
        ".eslintrc" | ".prettierrc" | ".babelrc" | ".swcrc" | "tsconfig.json" | "jsconfig.json"
        | "package.json" | "composer.json" | ".luaurc" | "place.json" => Some("json"),
        "gemfile" | "rakefile" | "podfile" | "vagrantfile" | "brewfile" => Some("ruby"),
        _ => None,
    }
}

fn detect_extension(ext: &str) -> Option<&'static str> {
    match ext.to_ascii_lowercase().as_str() {
        "rs" => Some("rust"),
        "ts" | "mts" | "cts" => Some("typescript"),
        "tsx" => Some("tsx"),
        "js" | "mjs" | "cjs" | "jsx" => Some("javascript"),
        "py" | "pyi" | "pyw" => Some("python"),
        "go" => Some("go"),
        "c" | "h" => Some("c"),
        "cpp" | "cc" | "cxx" | "hpp" | "hh" | "hxx" | "inl" => Some("cpp"),
        "cs" | "csx" => Some("csharp"),
        "java" => Some("java"),
        "kt" | "kts" | "ktm" => Some("kotlin"),
        "swift" => Some("swift"),
        "zig" | "zon" => Some("zig"),
        "luau" => Some("luau"),
        "lua" => Some("lua"),
        "rb" | "gemspec" | "rake" => Some("ruby"),
        "php" | "php3" | "php4" | "php5" | "phtml" => Some("php"),
        "ex" | "exs" => Some("elixir"),
        "scala" | "sc" | "sbt" => Some("scala"),
        "html" | "htm" | "xhtml" | "xml" | "svg" | "xaml" | "csproj" | "plist" | "manifest" => {
            Some("html")
        }
        "css" | "scss" | "less" => Some("css"),
        "astro" => Some("astro"),
        "svelte" => Some("svelte"),
        "json" | "jsonc" | "json5" | "jsonl" | "arb" => Some("json"),
        "toml" => Some("toml"),
        "yaml" | "yml" => Some("yaml"),
        "sql" | "ddl" | "dml" => Some("sql"),
        "graphql" | "gql" => Some("graphql"),
        "proto" => Some("proto"),
        "sh" | "bash" | "zsh" | "ksh" => Some("bash"),
        "cmake" => Some("cmake"),
        "mk" | "mak" => Some("make"),
        "md" | "markdown" | "mdx" => Some("markdown"),
        "diff" | "patch" => Some("diff"),
        "ejs" => Some("ejs"),
        "erb" => Some("erb"),
        _ => None,
    }
}

fn detect_shebang(first_line: &str) -> Option<&'static str> {
    let trimmed = first_line.trim_start();
    let rest = trimmed.strip_prefix("#!")?.trim();
    let token = rest
        .split_whitespace()
        .map(|part| part.rsplit(['/', '\\']).next().unwrap_or(part))
        .find(|part| *part != "env" && !part.starts_with('-'))?;
    let lower = token.to_ascii_lowercase();
    if lower.starts_with("python") {
        Some("python")
    } else if matches!(lower.as_str(), "bash" | "sh" | "zsh" | "dash" | "ksh") {
        Some("bash")
    } else if matches!(lower.as_str(), "node" | "nodejs" | "deno" | "bun") {
        Some("javascript")
    } else if lower.starts_with("ruby") {
        Some("ruby")
    } else if lower.starts_with("php") {
        Some("php")
    } else if lower.starts_with("lua") {
        Some("lua")
    } else if lower == "elixir" {
        Some("elixir")
    } else {
        None
    }
}

/// Registers additional file/fence language aliases on `gpui-component`'s
/// `LanguageRegistry` so markdown code blocks and editors highlight common
/// spellings (`jsx`, `mjs`, `xml`, `svg`, `shell`, `patch`, `hpp`, `luau`, …).
pub fn register_aliases() {
    const ALIASES: &[(&str, &str)] = &[
        ("jsx", "javascript"),
        ("mjs", "javascript"),
        ("cjs", "javascript"),
        ("mts", "typescript"),
        ("cts", "typescript"),
        ("pyw", "python"),
        ("h", "c"),
        ("cc", "cpp"),
        ("cxx", "cpp"),
        ("hpp", "cpp"),
        ("hh", "cpp"),
        ("hxx", "cpp"),
        ("csx", "csharp"),
        ("c#", "csharp"),
        ("htm", "html"),
        ("xhtml", "html"),
        ("xml", "html"),
        ("svg", "html"),
        ("xaml", "html"),
        ("less", "css"),
        ("json5", "json"),
        ("jsonl", "json"),
        ("gql", "graphql"),
        ("zsh", "bash"),
        ("ksh", "bash"),
        ("shell", "bash"),
        ("shellscript", "bash"),
        ("mk", "make"),
        ("mak", "make"),
        ("patch", "diff"),
        ("luau", "lua"),
        ("gemspec", "ruby"),
        ("rake", "ruby"),
        ("exs", "elixir"),
        ("sc", "scala"),
        ("sbt", "scala"),
        ("zon", "zig"),
    ];
    let registry = LanguageRegistry::singleton();
    for &(alias, canonical) in ALIASES {
        if let Some(config) = registry.language(canonical) {
            registry.register(alias, &config);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_common_extensions() {
        assert_eq!(detect_for_path(Path::new("src/main.rs"), None).id, "rust");
        assert_eq!(detect_for_path(Path::new("init.luau"), None).id, "luau");
        assert_eq!(detect_for_path(Path::new("app.tsx"), None).id, "tsx");
        assert_eq!(
            detect_for_path(Path::new("index.ts"), None).id,
            "typescript"
        );
        assert_eq!(detect_for_path(Path::new("script.py"), None).id, "python");
        assert_eq!(detect_for_path(Path::new("Setup.cs"), None).id, "csharp");
        assert_eq!(detect_for_path(Path::new("engine.cpp"), None).id, "cpp");
        assert_eq!(detect_for_path(Path::new("server.go"), None).id, "go");
        assert_eq!(detect_for_path(Path::new("schema.sql"), None).id, "sql");
        assert_eq!(detect_for_path(Path::new("config.yml"), None).id, "yaml");
        assert_eq!(detect_for_path(Path::new("README.md"), None).id, "markdown");
        assert_eq!(detect_for_path(Path::new("fix.patch"), None).id, "diff");
    }

    #[test]
    fn detects_special_filenames() {
        assert_eq!(detect_for_path(Path::new("Cargo.toml"), None).id, "toml");
        assert_eq!(detect_for_path(Path::new("Cargo.lock"), None).id, "toml");
        assert_eq!(detect_for_path(Path::new("Makefile"), None).id, "make");
        assert_eq!(
            detect_for_path(Path::new("CMakeLists.txt"), None).id,
            "cmake"
        );
        assert_eq!(detect_for_path(Path::new(".bashrc"), None).id, "bash");
        assert_eq!(detect_for_path(Path::new("tsconfig.json"), None).id, "json");
    }

    #[test]
    fn detects_shebang_fallback() {
        assert_eq!(
            detect_for_path(Path::new("scripts/deploy"), Some("#!/usr/bin/env python3")).id,
            "python"
        );
        assert_eq!(
            detect_for_path(Path::new("scripts/run"), Some("#!/bin/bash")).id,
            "bash"
        );
        assert_eq!(
            detect_for_path(Path::new("bin/cli"), Some("#!/usr/bin/env node")).id,
            "javascript"
        );
        assert_eq!(
            detect_for_path(Path::new("NOTES"), Some("hello")).id,
            "text"
        );
    }

    #[test]
    fn resolves_aliases_and_unknowns() {
        assert_eq!(spec_by_id("rs").id, "rust");
        assert_eq!(spec_by_id("c++").id, "cpp");
        assert_eq!(spec_by_id("cs").id, "csharp");
        assert_eq!(spec_by_id("yml").id, "yaml");
        assert_eq!(spec_by_id("unknown-lang").id, "text");
    }

    #[test]
    fn registers_tree_sitter_aliases() {
        register_aliases();
        let reg = LanguageRegistry::singleton();
        for lang in [
            "rust",
            "typescript",
            "tsx",
            "python",
            "go",
            "cpp",
            "csharp",
            "jsx",
            "xml",
            "shell",
            "patch",
            "hpp",
        ] {
            assert!(
                reg.language(lang).is_some_and(|cfg| cfg.has_grammar()),
                "expected Tree-sitter grammar for {lang}"
            );
        }
    }
}
