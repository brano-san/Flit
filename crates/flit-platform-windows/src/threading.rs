use std::mem::ManuallyDrop;
use std::ops::Deref;
use std::sync::{Mutex, MutexGuard};
use std::thread::ThreadId;
use windows::Win32::Foundation::RPC_E_WRONG_THREAD;
use windows::Win32::Media::MediaFoundation::{IMFAttributes, IMFMediaType, IMFSample, IMFDXGIDeviceManager, IMFVideoSampleAllocatorEx};
use windows::Win32::System::Com::ITypeInfo;

pub(crate) struct ThreadBound<T> {
    owner: ThreadId,
    value: ManuallyDrop<T>,
}

impl<T> ThreadBound<T> {
    pub(crate) fn new(value: T) -> Self {
        Self { owner: std::thread::current().id(), value: ManuallyDrop::new(value) }
    }

    pub(crate) fn get(&self) -> windows_core::Result<&T> {
        if self.on_owner() {
            Ok(&self.value)
        } else {
            Err(RPC_E_WRONG_THREAD.into())
        }
    }

    fn on_owner(&self) -> bool {
        std::thread::current().id() == self.owner
    }
}

impl<T> Drop for ThreadBound<T> {
    fn drop(&mut self) {
        if self.on_owner() {
            unsafe { ManuallyDrop::drop(&mut self.value) }
        }
    }
}

unsafe impl<T> Send for ThreadBound<T> {}
unsafe impl<T> Sync for ThreadBound<T> {}

mod sealed {
    pub trait FreeThreadedInterface: windows_core::Interface {}
}

use sealed::FreeThreadedInterface;

impl FreeThreadedInterface for IMFMediaType {}
impl FreeThreadedInterface for IMFSample {}
impl FreeThreadedInterface for IMFDXGIDeviceManager {}
impl FreeThreadedInterface for IMFVideoSampleAllocatorEx {}
impl FreeThreadedInterface for IMFAttributes {}
impl FreeThreadedInterface for ITypeInfo {}

#[derive(Clone)]
pub(crate) struct FreeThreaded<T>(T);

impl<T: FreeThreadedInterface> FreeThreaded<T> {
    pub(crate) fn new(value: T) -> Self {
        Self(value)
    }

    pub(crate) fn into_inner(self) -> T {
        self.0
    }
}

impl<T> Deref for FreeThreaded<T> {
    type Target = T;

    fn deref(&self) -> &T {
        &self.0
    }
}

unsafe impl<T: FreeThreadedInterface> Send for FreeThreaded<T> {}
unsafe impl<T: FreeThreadedInterface> Sync for FreeThreaded<T> {}

pub(crate) fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}
