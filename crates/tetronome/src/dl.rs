//! Runtime loading of system libraries (Linux), so the binary never
//! hard-depends on X11 or Wayland client libraries.

use std::ffi::{CString, c_void};

/// A `dlopen`ed library. Handles are intentionally never closed: SDL holds
/// the same libraries for the life of the process.
pub struct Lib(*mut c_void);

impl Lib {
    pub fn open(name: &str) -> Result<Self, String> {
        let c = CString::new(name).map_err(|e| e.to_string())?;
        // SAFETY: plain dlopen of a system library.
        let h = unsafe { libc::dlopen(c.as_ptr(), libc::RTLD_NOW | libc::RTLD_LOCAL) };
        if h.is_null() { Err(format!("cannot load {name}")) } else { Ok(Self(h)) }
    }

    /// Resolve a function.
    ///
    /// # Safety
    /// `T` must be the symbol's real function-pointer type.
    pub unsafe fn sym<T: Copy>(&self, name: &str) -> Result<T, String> {
        let p = self.data(name)?;
        // SAFETY: the caller vouches for the type; `p` is non-null.
        Ok(unsafe { std::mem::transmute_copy(&p) })
    }

    /// Resolve a data symbol's address.
    pub fn data(&self, name: &str) -> Result<*const c_void, String> {
        let c = CString::new(name).map_err(|e| e.to_string())?;
        // SAFETY: handle is live.
        let p = unsafe { libc::dlsym(self.0, c.as_ptr()) };
        if p.is_null() { Err(format!("missing symbol {name}")) } else { Ok(p as *const c_void) }
    }
}
