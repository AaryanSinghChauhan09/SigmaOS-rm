use sigmaos_rm::remove;
use std::fs;

#[test]
fn removes_file() {
    let p = std::env::temp_dir().join(format!("sigrm-{}", std::process::id()));
    fs::write(&p, b"x").unwrap();
    remove(p.to_str().unwrap(), false, false).unwrap();
    assert!(!p.exists());
}

#[test]
fn removes_tree() {
    let dir = std::env::temp_dir().join(format!("sigrmd-{}", std::process::id()));
    fs::create_dir_all(dir.join("sub")).unwrap();
    fs::write(dir.join("sub/f"), b"x").unwrap();
    remove(dir.to_str().unwrap(), true, false).unwrap();
    assert!(!dir.exists());
}

#[test]
fn dir_without_recursive_fails() {
    let dir = std::env::temp_dir().join(format!("sigrm2-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    assert!(remove(dir.to_str().unwrap(), false, false).is_err());
    let _ = fs::remove_dir_all(&dir);
}
