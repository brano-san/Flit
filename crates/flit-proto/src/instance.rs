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
}

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reply {
    Accepted,
}

pub fn write_open(writer: &mut impl Write, open: &Open) -> Result<(), ProtoError> {
    let mut out = Vec::new();
    encode_limited(&Hello::new(Protocol::Instance, VERSION), &mut out, MAX_FRAME)?;
    encode_limited(&Request::Open(open.clone()), &mut out, MAX_FRAME)?;
    writer.write_all(&out)?;
    Ok(())
}

pub fn read_accept(reader: &mut impl Read) -> Result<(), ProtoError> {
    read_hello(reader, &Hello::new(Protocol::Instance, VERSION))?;
    let Reply::Accepted = read_frame_limited(reader, &mut Vec::new(), MAX_FRAME)?;
    Ok(())
}

pub fn read_open(reader: &mut impl Read, writer: &mut impl Write) -> Result<Open, ProtoError> {
    let ours = Hello::new(Protocol::Instance, VERSION);
    let theirs = read_hello(reader, &ours);
    write_frame(writer, &ours)?;
    theirs?;
    let Request::Open(open) = read_frame_limited(reader, &mut Vec::new(), MAX_FRAME)?;
    Ok(open)
}

pub fn accept(writer: &mut impl Write) -> Result<(), ProtoError> {
    write_frame(writer, &Reply::Accepted)
}

#[cfg(test)]
#[path = "../test/instance.rs"]
mod tests;
