use serde::de::DeserializeOwned;
use serde::Serialize;
use std::fs;
use std::io;
use std::path::Path;

pub(crate) fn load<T: DeserializeOwned + Default>(path: &Path) -> T {
    fs::read(path).ok().and_then(|raw| serde_json::from_slice(&raw).ok()).unwrap_or_default()
}

pub(crate) fn save<T: Serialize>(path: &Path, value: &T) -> io::Result<()> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    let staged = path.with_extension("json.new");
    fs::write(&staged, serde_json::to_vec_pretty(value)?)?;
    fs::rename(&staged, path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_missing_or_damaged_file_starts_from_the_default() {
        let dir = std::env::temp_dir().join(format!("droiddock-store-{}", std::process::id()));
        let path = dir.join("nested").join("list.json");
        assert_eq!(load::<Vec<u32>>(&path), Vec::<u32>::new());
        save(&path, &vec![1u32, 2]).unwrap();
        assert_eq!(load::<Vec<u32>>(&path), vec![1, 2]);
        save(&path, &vec![3u32]).unwrap();
        assert_eq!(load::<Vec<u32>>(&path), vec![3]);
        fs::write(&path, b"{broken").unwrap();
        assert_eq!(load::<Vec<u32>>(&path), Vec::<u32>::new());
        fs::remove_dir_all(dir).unwrap();
    }
}
