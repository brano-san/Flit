use crate::transport::{encode_limited, read_frame_limited, read_hello, write_frame, Hello, Protocol};
use crate::ProtoError;
use std::io::{Read, Write};
use flit_core::Open;
use serde::{Deserialize, Serialize};

pub const VERSION: u32 = 3;

pub const MAX_FRAME: usize = 256 << 10;

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
pub enum Request {
    Open(Open),
    Probe,
}

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reply {
    Accepted,
    Exiting,
}

pub fn write_request(writer: &mut impl Write, request: &Request) -> Result<(), ProtoError> {
    let mut out = Vec::new();
    encode_limited(&Hello::new(Protocol::Instance, VERSION), &mut out, MAX_FRAME)?;
    encode_limited(request, &mut out, MAX_FRAME)?;
    writer.write_all(&out)?;
    Ok(())
}

pub fn read_reply(reader: &mut impl Read) -> Result<Reply, ProtoError> {
    read_hello(reader, &Hello::new(Protocol::Instance, VERSION))?;
    read_frame_limited(reader, &mut Vec::new(), MAX_FRAME)
}

pub fn read_request(reader: &mut impl Read, writer: &mut impl Write) -> Result<Request, ProtoError> {
    let ours = Hello::new(Protocol::Instance, VERSION);
    let theirs = read_hello(reader, &ours);
    write_frame(writer, &ours)?;
    theirs?;
    read_frame_limited(reader, &mut Vec::new(), MAX_FRAME)
}

pub fn write_reply(writer: &mut impl Write, reply: Reply) -> Result<(), ProtoError> {
    write_frame(writer, &reply)
}

#[cfg(test)]
#[path = "../test/instance.rs"]
mod tests;
