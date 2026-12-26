use flit_platform_linux::{percent_decode, percent_encode, percent_encode_keeping};

pub(crate) fn file_uri(path: &[u8]) -> String {
    format!("file://{}", percent_encode(path))
}

pub(crate) fn thumbnail_uri(path: &[u8]) -> String {
    format!("file://{}", percent_encode_keeping(path, b"-_.~/!$&'()*+,:=@"))
}

pub(crate) fn path_of_uri(uri: &[u8]) -> Option<Vec<u8>> {
    let rest = uri.strip_prefix(b"file://")?;
    let (host, path) = rest.split_at(rest.iter().position(|&b| b == b'/')?);
    if !host.is_empty() && host != b"localhost" && host != hostname().as_slice() {
        return None;
    }
    let path = percent_decode(path.split(|b| b"?#".contains(b)).next()?);
    (!path.contains(&0)).then_some(path)
}

fn hostname() -> Vec<u8> {
    let mut buf = [0u8; 256];
    if unsafe { libc::gethostname(buf.as_mut_ptr().cast(), buf.len()) } != 0 {
        return Vec::new();
    }
    buf[..buf.iter().position(|&b| b == 0).unwrap_or(buf.len())].to_vec()
}

#[cfg(test)]
#[path = "../test/uri.rs"]
mod tests;
