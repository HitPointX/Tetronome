//! Which parts of the window receive the pointer. Overlay mode shrinks this
//! to a small handle so clicks pass through to whatever is underneath.
//!
//! SDL has no API for "visible but click-through": `SDL_SetWindowShape` ties
//! input to visible alpha. So this sets the platform input region directly:
//! `wl_surface_set_input_region` on Wayland, the X Shape extension's input
//! shape on X11. Both libraries are loaded at runtime (SDL already loaded
//! them), so the binary never hard-depends on either.
//!
//! Windows and macOS are not implemented yet: there overlay mode is
//! always-on-top only, and `InputRegion::supported` says so.

use sdl3::sys;
use tetronome_core::mesh::Rect;

pub struct InputRegion {
    #[cfg(target_os = "linux")]
    backend: Option<linux::Backend>,
}

impl InputRegion {
    /// Prepare input-region control for `window`. Never fails: unsupported
    /// platforms simply report `supported() == false`.
    pub fn new(window: *mut sys::video::SDL_Window) -> Self {
        #[cfg(target_os = "linux")]
        {
            let backend = linux::Backend::new(window).map_err(|e| eprintln!("click-through unavailable: {e}")).ok();
            Self { backend }
        }
        #[cfg(not(target_os = "linux"))]
        {
            let _ = window;
            Self {}
        }
    }

    pub fn supported(&self) -> bool {
        #[cfg(target_os = "linux")]
        return self.backend.is_some();
        #[cfg(not(target_os = "linux"))]
        false
    }

    /// Restrict pointer input to `rects` (window coordinates, in points), or
    /// accept it everywhere with `None`. Takes effect on the next frame.
    pub fn set(&mut self, rects: Option<&[Rect]>) {
        #[cfg(target_os = "linux")]
        if let Some(b) = self.backend.as_mut() {
            b.set(rects);
        }
        #[cfg(not(target_os = "linux"))]
        let _ = rects;
    }
}

#[cfg(target_os = "linux")]
mod linux {
    use std::ffi::{CStr, c_char, c_int, c_void};

    use sdl3::sys;
    use tetronome_core::mesh::Rect;

    use crate::dl::Lib;

    pub enum Backend {
        Wayland(wayland::Input),
        X11(x11::Input),
    }

    impl Backend {
        pub fn new(window: *mut sys::video::SDL_Window) -> Result<Self, String> {
            // SAFETY: plain property queries on a live window.
            unsafe {
                let driver = CStr::from_ptr(sys::video::SDL_GetCurrentVideoDriver()).to_string_lossy().into_owned();
                let props = sys::video::SDL_GetWindowProperties(window);
                match driver.as_str() {
                    "wayland" => {
                        let display = sys::properties::SDL_GetPointerProperty(
                            props,
                            sys::video::SDL_PROP_WINDOW_WAYLAND_DISPLAY_POINTER,
                            std::ptr::null_mut(),
                        );
                        let surface = sys::properties::SDL_GetPointerProperty(
                            props,
                            sys::video::SDL_PROP_WINDOW_WAYLAND_SURFACE_POINTER,
                            std::ptr::null_mut(),
                        );
                        wayland::Input::new(display, surface).map(Backend::Wayland)
                    }
                    "x11" => {
                        let display = sys::properties::SDL_GetPointerProperty(
                            props,
                            sys::video::SDL_PROP_WINDOW_X11_DISPLAY_POINTER,
                            std::ptr::null_mut(),
                        );
                        let xwindow = sys::properties::SDL_GetNumberProperty(
                            props,
                            sys::video::SDL_PROP_WINDOW_X11_WINDOW_NUMBER,
                            0,
                        );
                        let density = sys::video::SDL_GetWindowPixelDensity(window).max(1.0);
                        x11::Input::new(display, xwindow as u64, density).map(Backend::X11)
                    }
                    other => Err(format!("not implemented for the {other} video driver")),
                }
            }
        }

        pub fn set(&mut self, rects: Option<&[Rect]>) {
            match self {
                Backend::Wayland(w) => w.set(rects),
                Backend::X11(x) => x.set(rects),
            }
        }
    }

    pub mod wayland {
        use super::*;

        type MarshalFlags = unsafe extern "C" fn(*mut c_void, u32, *const c_void, u32, u32, ...) -> *mut c_void;
        type ProxyFn = unsafe extern "C" fn(*mut c_void);
        type ProxyVersion = unsafe extern "C" fn(*mut c_void) -> u32;
        type ProxyWrap = unsafe extern "C" fn(*mut c_void) -> *mut c_void;
        type ProxySetQueue = unsafe extern "C" fn(*mut c_void, *mut c_void);
        type AddListener = unsafe extern "C" fn(*mut c_void, *const c_void, *mut c_void) -> c_int;
        type CreateQueue = unsafe extern "C" fn(*mut c_void) -> *mut c_void;
        type RoundtripQueue = unsafe extern "C" fn(*mut c_void, *mut c_void) -> c_int;

        // Opcodes from wayland.xml.
        const DISPLAY_GET_REGISTRY: u32 = 1;
        const REGISTRY_BIND: u32 = 0;
        const COMPOSITOR_CREATE_REGION: u32 = 1;
        const REGION_DESTROY: u32 = 0;
        const REGION_ADD: u32 = 1;
        const SURFACE_SET_INPUT_REGION: u32 = 5;
        const MARSHAL_FLAG_DESTROY: u32 = 1;

        #[repr(C)]
        struct RegistryListener {
            global: unsafe extern "C" fn(*mut c_void, *mut c_void, u32, *const c_char, u32),
            global_remove: unsafe extern "C" fn(*mut c_void, *mut c_void, u32),
        }

        #[derive(Default)]
        struct Found {
            compositor: Option<(u32, u32)>,
        }

        unsafe extern "C" fn on_global(
            data: *mut c_void,
            _: *mut c_void,
            name: u32,
            iface: *const c_char,
            version: u32,
        ) {
            // SAFETY: `data` is the `Found` passed to add_listener, alive for the roundtrip.
            unsafe {
                if CStr::from_ptr(iface).to_bytes() == b"wl_compositor" {
                    (*(data as *mut Found)).compositor = Some((name, version));
                }
            }
        }

        unsafe extern "C" fn on_global_remove(_: *mut c_void, _: *mut c_void, _: u32) {}

        static LISTENER: RegistryListener = RegistryListener { global: on_global, global_remove: on_global_remove };

        pub struct Input {
            marshal: MarshalFlags,
            version: ProxyVersion,
            region_iface: *const c_void,
            compositor: *mut c_void,
            surface: *mut c_void,
        }

        impl Input {
            pub fn new(display: *mut c_void, surface: *mut c_void) -> Result<Self, String> {
                if display.is_null() || surface.is_null() {
                    return Err("SDL did not expose the Wayland surface".into());
                }
                let lib = Lib::open("libwayland-client.so.0")?;
                // SAFETY: signatures follow wayland-client-core.h; interface
                // symbols are `struct wl_interface` objects whose first field
                // is the name. All requests go through our own event queue,
                // so SDL's queue and listeners are never disturbed.
                unsafe {
                    let marshal: MarshalFlags = lib.sym("wl_proxy_marshal_flags")?;
                    let version: ProxyVersion = lib.sym("wl_proxy_get_version")?;
                    let wrap: ProxyWrap = lib.sym("wl_proxy_create_wrapper")?;
                    let unwrap: ProxyFn = lib.sym("wl_proxy_wrapper_destroy")?;
                    let set_queue: ProxySetQueue = lib.sym("wl_proxy_set_queue")?;
                    let add_listener: AddListener = lib.sym("wl_proxy_add_listener")?;
                    let destroy: ProxyFn = lib.sym("wl_proxy_destroy")?;
                    let create_queue: CreateQueue = lib.sym("wl_display_create_queue")?;
                    let roundtrip: RoundtripQueue = lib.sym("wl_display_roundtrip_queue")?;
                    let registry_iface = lib.data("wl_registry_interface")?;
                    let compositor_iface = lib.data("wl_compositor_interface")?;
                    let region_iface = lib.data("wl_region_interface")?;

                    let queue = create_queue(display);
                    let wrapper = wrap(display);
                    set_queue(wrapper, queue);
                    let registry = marshal(
                        wrapper,
                        DISPLAY_GET_REGISTRY,
                        registry_iface,
                        version(wrapper),
                        0,
                        std::ptr::null::<c_void>(),
                    );
                    unwrap(wrapper);
                    let mut found = Found::default();
                    add_listener(registry, &LISTENER as *const _ as *const c_void, &mut found as *mut _ as *mut c_void);
                    roundtrip(display, queue);

                    let result = match found.compositor {
                        Some((name, advertised)) => {
                            let v = advertised.min(4);
                            let iface_name = *(compositor_iface as *const *const c_char);
                            let compositor = marshal(
                                registry,
                                REGISTRY_BIND,
                                compositor_iface,
                                v,
                                0,
                                name,
                                iface_name,
                                v,
                                std::ptr::null::<c_void>(),
                            );
                            Ok(Self { marshal, version, region_iface, compositor, surface })
                        }
                        None => Err("compositor did not advertise wl_compositor".into()),
                    };
                    destroy(registry);
                    // The queue lives as long as the compositor proxy bound to
                    // it (the process). wl_compositor has no events, so
                    // nothing ever accumulates on it.
                    result
                }
            }

            pub fn set(&mut self, rects: Option<&[Rect]>) {
                // SAFETY: live proxies; request signatures from wayland.xml.
                unsafe {
                    let m = self.marshal;
                    let sv = (self.version)(self.surface);
                    match rects {
                        None => {
                            m(
                                self.surface,
                                SURFACE_SET_INPUT_REGION,
                                std::ptr::null(),
                                sv,
                                0,
                                std::ptr::null::<c_void>(),
                            );
                        }
                        Some(rects) => {
                            let cv = (self.version)(self.compositor);
                            let region = m(
                                self.compositor,
                                COMPOSITOR_CREATE_REGION,
                                self.region_iface,
                                cv,
                                0,
                                std::ptr::null::<c_void>(),
                            );
                            for r in rects {
                                let (x, y, w, h) = (r.x as i32, r.y as i32, r.w.ceil() as i32, r.h.ceil() as i32);
                                m(region, REGION_ADD, std::ptr::null(), cv, 0, x, y, w, h);
                            }
                            m(self.surface, SURFACE_SET_INPUT_REGION, std::ptr::null(), sv, 0, region);
                            m(region, REGION_DESTROY, std::ptr::null(), cv, MARSHAL_FLAG_DESTROY);
                        }
                    }
                }
            }
        }
    }

    pub mod x11 {
        use super::*;

        #[repr(C)]
        struct XRectangle {
            x: i16,
            y: i16,
            width: u16,
            height: u16,
        }

        type CombineRectangles =
            unsafe extern "C" fn(*mut c_void, u64, c_int, c_int, c_int, *const XRectangle, c_int, c_int, c_int);
        type CombineMask = unsafe extern "C" fn(*mut c_void, u64, c_int, c_int, c_int, u64, c_int);
        type Flush = unsafe extern "C" fn(*mut c_void) -> c_int;

        const SHAPE_INPUT: c_int = 2;
        const SHAPE_SET: c_int = 0;
        const UNSORTED: c_int = 0;

        pub struct Input {
            display: *mut c_void,
            window: u64,
            density: f32,
            combine_rects: CombineRectangles,
            combine_mask: CombineMask,
            flush: Flush,
        }

        impl Input {
            pub fn new(display: *mut c_void, window: u64, density: f32) -> Result<Self, String> {
                if display.is_null() || window == 0 {
                    return Err("SDL did not expose the X11 window".into());
                }
                let xext = Lib::open("libXext.so.6")?;
                let x11 = Lib::open("libX11.so.6")?;
                // SAFETY: signatures from X11/extensions/shape.h and Xlib.h.
                unsafe {
                    Ok(Self {
                        display,
                        window,
                        density,
                        combine_rects: xext.sym("XShapeCombineRectangles")?,
                        combine_mask: xext.sym("XShapeCombineMask")?,
                        flush: x11.sym("XFlush")?,
                    })
                }
            }

            pub fn set(&mut self, rects: Option<&[Rect]>) {
                let d = self.density;
                // SAFETY: live display and window owned by SDL.
                unsafe {
                    match rects {
                        // A `None` mask restores the default (whole window) input shape.
                        None => (self.combine_mask)(self.display, self.window, SHAPE_INPUT, 0, 0, 0, SHAPE_SET),
                        Some(rects) => {
                            let xr: Vec<XRectangle> = rects
                                .iter()
                                .map(|r| XRectangle {
                                    x: (r.x * d) as i16,
                                    y: (r.y * d) as i16,
                                    width: (r.w * d).ceil() as u16,
                                    height: (r.h * d).ceil() as u16,
                                })
                                .collect();
                            (self.combine_rects)(
                                self.display,
                                self.window,
                                SHAPE_INPUT,
                                0,
                                0,
                                xr.as_ptr(),
                                xr.len() as c_int,
                                SHAPE_SET,
                                UNSORTED,
                            );
                        }
                    }
                    (self.flush)(self.display);
                }
            }
        }
    }
}
