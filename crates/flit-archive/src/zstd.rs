use ruzstd::decoding::{FrameDecoder, StreamingDecoder};
use std::io::{self, BufRead, Read};

pub const MAGIC: [u8; 4] = [0x28, 0xb5, 0x2f, 0xfd];

enum State<R: BufRead> {
    Frame(Box<StreamingDecoder<R, FrameDecoder>>),
    Between(R),
    Done,
}

pub struct ZstdReader<R: BufRead> {
    state: State<R>,
}

pub fn reader<R: BufRead>(source: R) -> ZstdReader<R> {
    ZstdReader { state: State::Between(source) }
}

fn invalid(e: impl std::fmt::Display) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, e.to_string())
}

fn skippable(head: &[u8]) -> bool {
    head.len() >= 4 && head[0] & 0xf0 == 0x50 && head[1..4] == [0x2a, 0x4d, 0x18]
}

impl<R: BufRead> Read for ZstdReader<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        loop {
            match std::mem::replace(&mut self.state, State::Done) {
                State::Done => return Ok(0),
                State::Frame(mut frame) => {
                    let n = frame.read(buf)?;
                    if n > 0 || buf.is_empty() {
                        self.state = State::Frame(frame);
                        return Ok(n);
                    }
                    self.state = State::Between(frame.into_inner());
                }
                State::Between(mut source) => {
                    let head = source.fill_buf()?;
                    if head.is_empty() {
                        return Ok(0);
                    }
                    if head.len() >= 4 && skippable(head) {
                        let mut header = [0u8; 8];
                        source.read_exact(&mut header)?;
                        let len = u64::from(u32::from_le_bytes([header[4], header[5], header[6], header[7]]));
                        if io::copy(&mut (&mut source).take(len), &mut io::sink())? != len {
                            return Err(io::ErrorKind::UnexpectedEof.into());
                        }
                        self.state = State::Between(source);
                        continue;
                    }
                    self.state = State::Frame(Box::new(StreamingDecoder::new(source).map_err(invalid)?));
                }
            }
        }
    }
}

pub fn content_size(head: &[u8]) -> Option<u64> {
    if head.get(..4)? != MAGIC {
        return None;
    }
    let descriptor = *head.get(4)?;
    let single = descriptor & 0x20 != 0;
    let size_flag = descriptor >> 6;
    let dictionary = [0usize, 1, 2, 4][usize::from(descriptor & 3)];
    let at = 5 + usize::from(!single) + dictionary;
    let width = match (size_flag, single) {
        (0, false) => return None,
        (0, true) => 1,
        (1, _) => 2,
        (2, _) => 4,
        _ => 8,
    };
    let bytes = head.get(at..at + width)?;
    let mut value = [0u8; 8];
    value[..width].copy_from_slice(bytes);
    let n = u64::from_le_bytes(value);
    Some(if width == 2 { n + 256 } else { n })
}
