use std::cell::Cell;
use std::io::{self, Read, Seek, SeekFrom};
use std::rc::Rc;

const MAX_METADATA: u64 = 8 << 20;

struct Span {
    position: Cell<u64>,
    limit: Cell<u64>,
}

pub(crate) struct Metered<R> {
    inner: R,
    span: Rc<Span>,
}

impl<R: Read> Read for Metered<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let position = self.span.position.get();
        let left = self.span.limit.get().saturating_sub(position);
        if left == 0 && !buf.is_empty() {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "the entry metadata is too large"));
        }
        let n = buf.len().min(usize::try_from(left).unwrap_or(usize::MAX));
        let read = self.inner.read(&mut buf[..n])?;
        self.span.position.set(position + read as u64);
        Ok(read)
    }
}

impl<R: Seek> Seek for Metered<R> {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        let position = self.inner.seek(to)?;
        self.span.position.set(position);
        Ok(position)
    }
}

pub(crate) struct Tarball<R: Read> {
    archive: tar::Archive<Metered<R>>,
    span: Rc<Span>,
}

impl<R: Read> Tarball<R> {
    pub(crate) fn new(inner: R) -> Self {
        let span = Rc::new(Span { position: Cell::new(0), limit: Cell::new(MAX_METADATA) });
        Self { archive: tar::Archive::new(Metered { inner, span: span.clone() }), span }
    }

    pub(crate) fn entries(&mut self) -> io::Result<Entries<'_, R>> {
        Ok(Entries { entries: self.archive.entries()?, span: self.span.clone() })
    }
}

impl<R: Read + Seek> Tarball<R> {
    pub(crate) fn entries_with_seek(&mut self) -> io::Result<Entries<'_, R>> {
        Ok(Entries { entries: self.archive.entries_with_seek()?, span: self.span.clone() })
    }
}

pub(crate) type Entry<'a, R> = tar::Entry<'a, Metered<R>>;

pub(crate) struct Entries<'a, R: Read> {
    entries: tar::Entries<'a, Metered<R>>,
    span: Rc<Span>,
}

impl<'a, R: Read> Iterator for Entries<'a, R> {
    type Item = io::Result<Entry<'a, R>>;

    fn next(&mut self) -> Option<Self::Item> {
        let entry = self.entries.next()?;
        Some(entry.and_then(|entry| {
            let stored = stored_size(&entry)?;
            self.span.limit.set(self.span.position.get().saturating_add(stored).saturating_add(MAX_METADATA));
            Ok(entry)
        }))
    }
}

pub(crate) fn stored_size<R: Read>(entry: &tar::Entry<'_, R>) -> io::Result<u64> {
    if entry.header().entry_type().is_gnu_sparse() {
        entry.header().entry_size()
    } else {
        Ok(entry.size())
    }
}
