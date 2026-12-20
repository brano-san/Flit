macro_rules! library_api {
    ($vis:vis struct $api:ident from $libs:tt $(with $flags:path)? {
        $($(#[$attr:meta])* $field_vis:vis $field:ident = $symbol:literal: fn($($arg:ty),*) $(-> $ret:ty)?;)*
    }) => {
        $vis struct $api {
            $($(#[$attr])* $field_vis $field: unsafe extern "C" fn($($arg),*) $(-> $ret)?,)*
            _library: libloading::Library,
        }

        impl $api {
            fn load() -> Option<Self> {
                $libs.into_iter().find_map(|name| {
                    let flags = libc::RTLD_NOW | libc::RTLD_LOCAL $(| $flags)?;
                    let raw = unsafe { libloading::os::unix::Library::open(Some(name), flags) }.ok()?;
                    let library = libloading::Library::from(raw);
                    Some(Self {
                        $($(#[$attr])* $field: *unsafe { library.get::<Option<unsafe extern "C" fn($($arg),*) $(-> $ret)?>>($symbol) }.ok()?.lift_option()?,)*
                        _library: library,
                    })
                })
            }
        }
    };
}

pub(crate) use library_api;

#[cfg(test)]
#[path = "../test/symbols.rs"]
mod tests;
