//! The shell's GSK renderer under software OpenGL.
//!
//! GSK declines its GL renderer when OpenGL is llvmpipe ("Not using GL:
//! renderer is llvmpipe"), but without a hardware Vulkan device its
//! fallback chain takes the same llvmpipe GL renderer anyway
//! (`gskrenderer.c`: the GL fallback precedes cairo). On llvmpipe every
//! new shader variant is compiled through LLVM, and the shell's
//! surfaces keep producing new ones: on the Marlin benchmark VM the
//! shell spent about 4 CPU-seconds on three overview searches, and a
//! local replica put three quarters of the first one in LLVM. The
//! cairo renderer draws the same nodes on the CPU without a compiler,
//! so the shell takes it whenever OpenGL is a software rasterizer.
//! `GSK_RENDERER`, when set, still decides: a compositor on software GL
//! sets it to cairo for its shell (`tuna_shell_control::gl`), and the
//! shell then creates no GL context at all. The probe below is for a
//! shell started any other way; it leaves Mesa and llvmpipe's rasterizer
//! threads loaded for the life of the process, which on the nested
//! llvmpipe session measured 24 MiB of private memory and 25 threads.

use std::ffi::CStr;

use gtk4 as gtk;
use gtk4::prelude::*;

/// Choose the cairo renderer when OpenGL on `display` is a software
/// rasterizer. Call before the first window is realized: GSK reads
/// `GSK_RENDERER` once, for the first renderer it creates.
pub fn prefer_cairo_on_software_gl(display: &gtk::gdk::Display) {
    use tuna_shell_control::gl;
    if std::env::var_os(gl::GSK_RENDERER_ENV).is_some() {
        return;
    }
    let Some(renderer) = gl_renderer(display) else {
        return;
    };
    if gl::is_software_renderer(&renderer) {
        eprintln!("tuna-shell-gtk: OpenGL is {renderer}; drawing with cairo");
        // After gtk::init, GLib's and Mesa's threads may be running.
        // glibc 2.41+ never frees an environ array that setenv replaced, so
        // their getenv calls never read freed memory, and GSK reads this
        // variable on this thread when it creates the first renderer.
        // Debian trixie ships 2.41, Ubuntu 26.04 2.43, Arch newer.
        std::env::set_var(gl::GSK_RENDERER_ENV, gl::GSK_RENDERER_CAIRO);
    }
}

/// `GL_RENDERER` of a GL context on `display`, as GSK's own check reads
/// it; `None` without OpenGL.
fn gl_renderer(display: &gtk::gdk::Display) -> Option<String> {
    display.prepare_gl().ok()?;
    let context = display.create_gl_context().ok()?;
    context.realize().ok()?;
    context.make_current();
    let renderer = gl_get_renderer();
    gtk::gdk::GLContext::clear_current();
    renderer
}

/// `glGetString(GL_RENDERER)` for the current context, through the
/// libepoxy dispatch GDK itself links (no GL loader of our own).
fn gl_get_renderer() -> Option<String> {
    const GL_RENDERER: u32 = 0x1F01;
    type GetString = unsafe extern "C" fn(u32) -> *const libc::c_char;
    // SAFETY: libepoxy exports `epoxy_glGetString` as a variable holding
    // the dispatch function (`PFNGLGETSTRINGPROC`, never null once the
    // library is loaded); a missing symbol yields null and `None`. The
    // returned string is static, NUL-terminated GL state, and a context
    // is current.
    unsafe {
        let symbol = libc::dlsym(libc::RTLD_DEFAULT, c"epoxy_glGetString".as_ptr());
        if symbol.is_null() {
            return None;
        }
        let get = (*symbol.cast::<Option<GetString>>())?;
        let text = get(GL_RENDERER);
        (!text.is_null()).then(|| CStr::from_ptr(text).to_string_lossy().into_owned())
    }
}
