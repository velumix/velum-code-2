use super::*;
struct Fixture(PathBuf);
impl Fixture {
    fn new() -> Self {
        let p = std::env::temp_dir().join(format!("velum-tools-{}", uuid::Uuid::new_v4()));
        fs::create_dir(&p).unwrap();
        Self(fs::canonicalize(p).unwrap())
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
#[test]
fn removal_is_hash_guarded_and_confined() {
    let f = Fixture::new();
    fs::write(f.0.join("draft.txt"), "a").unwrap();
    let hash = inspect(&f.0, "draft.txt").unwrap()["sha256"]
        .as_str()
        .unwrap()
        .to_owned();
    fs::write(f.0.join("draft.txt"), "b").unwrap();
    assert!(delete(&f.0, "draft.txt", &hash).is_err());
    for path in [
        "../outside",
        "C:\\outside",
        ".git/config",
        "draft.txt:secret",
    ] {
        assert!(resolve(&f.0, path).is_err(), "{path}");
    }
    assert!(delete(&f.0, ".", &hash).is_err());
    let hash = inspect(&f.0, "draft.txt").unwrap()["sha256"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(delete(&f.0, "draft.txt", &hash).is_ok());
    assert!(!f.0.join("draft.txt").exists());
}
