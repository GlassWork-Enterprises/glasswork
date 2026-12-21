use std::path::PathBuf;

pub fn resolve_path(raw_path: &str, default_cwd: Option<&str>) -> PathBuf {
    let path_buf = PathBuf::from(raw_path);
    if path_buf.is_relative() {
        match default_cwd {
            Some(cwd) => PathBuf::from(cwd).join(&path_buf),
            None => path_buf,
        }
    } else {
        path_buf
    }
}
