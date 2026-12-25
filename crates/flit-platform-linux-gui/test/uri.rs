use super::*;

#[test]
fn local_uris_name_one_path_in_every_accepted_form() {
    let own = [b"file://", hostname().as_slice(), b"/a%20b"].concat();
    let table: [(&[u8], Option<&[u8]>); 12] = [
        (b"file:///a%20b", Some(b"/a b")),
        (b"file://localhost/a%20b", Some(b"/a b")),
        (&own, Some(b"/a b")),
        (b"file:///x%FF", Some(b"/x\xFF")),
        (b"file:///a%23b%3Fc", Some(b"/a#b?c")),
        (b"file:///a?query", Some(b"/a")),
        (b"file:///a#part", Some(b"/a")),
        (b"file:///a%00b", None),
        (b"file://elsewhere.invalid/a", None),
        (b"file://relative", None),
        (b"/plain", None),
        (b"http://localhost/a", None),
    ];
    for (uri, path) in table {
        assert_eq!(path_of_uri(uri).as_deref(), path, "{}", String::from_utf8_lossy(uri));
    }
}

#[test]
fn built_uris_read_back_as_the_same_bytes() {
    let path: Vec<u8> = std::iter::once(b'/').chain(1..=255).collect();
    assert_eq!(path_of_uri(file_uri(&path).as_bytes()), Some(path.clone()));
    assert_eq!(path_of_uri(thumbnail_uri(&path).as_bytes()), Some(path));
}
