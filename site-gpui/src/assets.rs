//! Compile-time embedded brand assets layered behind `ely_core::Assets::before(...)`.
use std::borrow::Cow;

use gpui::{AssetSource, Result, SharedString};

#[derive(Clone, Copy)]
pub struct SiteAssets;

impl AssetSource for SiteAssets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        match path {
            "assets/velum.svg" => Ok(Some(Cow::Borrowed(include_bytes!("../assets/velum.svg")))),
            _ => Ok(None),
        }
    }

    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        let mut out = Vec::new();
        if "assets/velum.svg".starts_with(path) {
            out.push("assets/velum.svg".into());
        }
        Ok(out)
    }
}
