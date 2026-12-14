use std::fs::{self, File};
use std::io::{self, Write};
use std::path::PathBuf;

pub struct Fixture(pub PathBuf);

impl Fixture {
    pub fn new(name: &str, data: &[u8]) -> io::Result<Self> {
        let path = std::env::temp_dir().join(format!("flit-bench-{}-{name}", std::process::id()));
        let mut file = File::create_new(&path)?;
        let fixture = Self(path);
        file.write_all(data)?;
        Ok(fixture)
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        if let Err(error) = fs::remove_file(&self.0) {
            eprintln!("unable to remove {}: {error}", self.0.display());
        }
    }
}
