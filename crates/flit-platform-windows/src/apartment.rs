use std::cell::Cell;
use windows::Win32::Foundation::RPC_E_CHANGED_MODE;
use windows::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, COINIT_MULTITHREADED};
use windows::Win32::System::Ole::{OleFlushClipboard, OleInitialize, OleUninitialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Model {
    Sta,
    Mta,
}

thread_local! {
    static APARTMENT: Cell<Option<Model>> = const { Cell::new(None) };
    static MISMATCH: Cell<bool> = const { Cell::new(false) };
    static OLE: Cell<bool> = const { Cell::new(false) };
    static OFFERED: Cell<bool> = const { Cell::new(false) };
}

pub(crate) fn enter(requested: Model) -> windows::core::Result<()> {
    let actual = if let Some(model) = APARTMENT.get() {
        model
    } else {
        let flags = match requested {
            Model::Sta => COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE,
            Model::Mta => COINIT_MULTITHREADED,
        };
        let result = unsafe { CoInitializeEx(None, flags) };
        let model = if result == RPC_E_CHANGED_MODE {
            match requested {
                Model::Sta => Model::Mta,
                Model::Mta => Model::Sta,
            }
        } else {
            result.ok().inspect_err(|error| tracing::warn!(?requested, %error, "COM initialization failed"))?;
            requested
        };
        APARTMENT.set(Some(model));
        model
    };
    if actual != requested && !MISMATCH.replace(true) {
        tracing::warn!(?requested, ?actual, "COM apartment mismatch");
    }
    Ok(())
}

pub(crate) fn ensure_ole() -> windows::core::Result<()> {
    if !OLE.get() {
        unsafe { OleInitialize(None) }.inspect_err(|error| tracing::warn!(%error, "OLE initialization failed"))?;
        OLE.set(true);
    }
    Ok(())
}

pub(crate) fn offered_clipboard() {
    OFFERED.set(true);
}

pub(crate) struct OleGuard;

impl Drop for OleGuard {
    fn drop(&mut self) {
        if OFFERED.replace(false) {
            if let Err(error) = unsafe { OleFlushClipboard() } {
                tracing::warn!(%error, "OLE clipboard flush failed");
            }
        }
        if OLE.replace(false) {
            unsafe { OleUninitialize() };
        }
    }
}

#[cfg(test)]
#[path = "../test/apartment.rs"]
mod tests;
