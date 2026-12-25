use super::*;
use crate::transport::{read_frame, write_frame, Hello, Protocol};
use flit_core::open::{parse_args, OpenTarget};
use std::io::Cursor;

#[test]
fn open_roundtrip_with_hello() {
    let args: Vec<Vec<u8>> = [r"/select,C:\Users\Ы\file.txt", "--new-window"].iter().map(|s| s.as_bytes().to_vec()).collect();
    let mut open = parse_args(&args, Some(br"C:\cwd".to_vec()));
    open.paths.push(vec![0xED, 0xA0, 0x80]);
    assert_eq!(open.target, OpenTarget::NewWindow);
    let hello = Hello::new(Protocol::Instance, VERSION);
    let mut wire = Vec::new();
    write_frame(&mut wire, &hello).unwrap();
    write_frame(&mut wire, &Request::Open(open.clone())).unwrap();
    let mut r = Cursor::new(wire);
    let mut buf = Vec::new();
    let theirs: Hello = read_frame(&mut r, &mut buf).unwrap();
    hello.check(&theirs).unwrap();
    assert_eq!(read_frame::<_, Request>(&mut r, &mut buf).unwrap(), Request::Open(open));
}

#[test]
fn the_launcher_activation_token_travels_with_the_open() {
    let open = flit_core::Open { paths: vec![b"/tmp".to_vec()], activation: Some("kwin-42_TIME7".into()), ..Default::default() };
    let mut wire = Vec::new();
    write_frame(&mut wire, &Request::Open(open.clone())).unwrap();
    let back: Request = read_frame(&mut Cursor::new(wire), &mut Vec::new()).unwrap();
    assert_eq!(back, Request::Open(open));
    const { assert!(VERSION == 3, "a new Open field needs a new protocol version, a new message that older versions may refuse does not") };
}

#[test]
fn the_instance_limit_applies_before_writing_either_frame() {
    let mut open = Open { paths: vec![vec![1; MAX_FRAME]], ..Default::default() };
    let overhead = postcard::to_allocvec(&Request::Open(open.clone())).unwrap().len() - MAX_FRAME;
    open.paths[0].truncate(MAX_FRAME - overhead);
    let mut wire = Vec::new();
    write_request(&mut wire, &Request::Open(open.clone())).unwrap();
    let mut reply = Vec::new();
    assert_eq!(read_request(&mut wire.as_slice(), &mut reply).unwrap(), Request::Open(open.clone()));
    write_reply(&mut reply, Reply::Exiting).unwrap();
    assert_eq!(read_reply(&mut reply.as_slice()).unwrap(), Reply::Exiting);
    open.paths[0].push(1);
    wire.clear();
    assert!(matches!(write_request(&mut wire, &Request::Open(open)), Err(ProtoError::TooLarge(n)) if n==MAX_FRAME+1));
    assert!(wire.is_empty());
}

#[test]
fn a_flit_from_before_probe_and_exiting_reads_every_open_and_acceptance_and_refuses_only_the_new_messages() {
    #[derive(Serialize, Deserialize, Debug, PartialEq)]
    enum OldRequest {
        Open(Open),
    }
    #[derive(Serialize, Deserialize, Debug, PartialEq)]
    enum OldReply {
        Accepted,
    }
    let open = Open { paths: vec![b"/tmp".to_vec()], target: OpenTarget::NewTab, activation: Some("token".into()), ..Default::default() };
    let sent = |request: &Request| {
        let mut wire = Vec::new();
        write_request(&mut wire, request).unwrap();
        let mut wire = Cursor::new(wire);
        read_hello(&mut wire, &Hello::new(Protocol::Instance, 3)).unwrap();
        read_frame::<_, OldRequest>(&mut wire, &mut Vec::new())
    };
    assert_eq!(sent(&Request::Open(open.clone())).unwrap(), OldRequest::Open(open.clone()));
    assert!(matches!(sent(&Request::Probe), Err(ProtoError::Decode(_))));
    let answered = |reply| {
        let mut wire = Vec::new();
        write_reply(&mut wire, reply).unwrap();
        read_frame::<_, OldReply>(&mut Cursor::new(wire), &mut Vec::new())
    };
    assert_eq!(answered(Reply::Accepted).unwrap(), OldReply::Accepted);
    assert!(matches!(answered(Reply::Exiting), Err(ProtoError::Decode(_))));
    let (mut wire, mut answer) = (Vec::new(), Vec::new());
    write_frame(&mut wire, &Hello::new(Protocol::Instance, 3)).unwrap();
    write_frame(&mut wire, &OldRequest::Open(open.clone())).unwrap();
    assert_eq!(read_request(&mut wire.as_slice(), &mut answer).unwrap(), Request::Open(open));
    write_frame(&mut answer, &OldReply::Accepted).unwrap();
    assert_eq!(read_reply(&mut answer.as_slice()).unwrap(), Reply::Accepted);
}
