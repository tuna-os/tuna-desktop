//! What the compositor and its shell agree on about OpenGL.
//!
//! GSK takes its GL renderer even on Mesa's software rasterizers (the GL
//! fallback precedes cairo in `gskrenderer.c`), which costs the shell an
//! LLVM shader compile per new shader variant and keeps Mesa, LLVM and
//! llvmpipe's rasterizer threads in the process for its lifetime. The
//! shell therefore draws with cairo whenever OpenGL is software. The
//! compositor knows that from its own context and says so in the shell's
//! environment ([`GSK_RENDERER_ENV`]), so the shell need not create a GL
//! context to find out.

/// GSK reads this once, for the first renderer it creates.
pub const GSK_RENDERER_ENV: &str = "GSK_RENDERER";

/// GSK's CPU renderer.
pub const GSK_RENDERER_CAIRO: &str = "cairo";

/// GDK reads this at start: a list of features to do without.
pub const GDK_DISABLE_ENV: &str = "GDK_DISABLE";

/// GDK without dma-buf textures: GTK applications then take video frames
/// in ordinary memory.
pub const GDK_DISABLE_DMABUF: &str = "dmabuf";

/// Whether a `GL_RENDERER` string names one of Mesa's software
/// rasterizers.
pub fn is_software_renderer(renderer: &str) -> bool {
    ["llvmpipe", "softpipe"]
        .iter()
        .any(|name| renderer.contains(name))
}

/// The GSK renderer a compositor whose own `GL_RENDERER` is `gl_renderer`
/// gives its shell: cairo on software GL, nothing (GSK's own choice) on a
/// GPU. `chosen` is whether the session already set [`GSK_RENDERER_ENV`],
/// which still decides.
pub fn shell_gsk_renderer(chosen: bool, gl_renderer: Option<&str>) -> Option<&'static str> {
    (!chosen && gl_renderer.is_some_and(is_software_renderer)).then_some(GSK_RENDERER_CAIRO)
}

/// What a session whose compositor's `GL_RENDERER` is `gl_renderer` turns
/// off in its applications' GDK: dma-bufs on software GL, nothing on a GPU.
///
/// GTK reads a dma-buf back through llvmpipe there, and llvmpipe unmaps a
/// read-only one, such as PipeWire's camera buffers, while its threads still
/// sample it. Camera crashed that way on most of its starts
/// (`docs/upstream-reports/mesa-llvmpipe-dmabuf-unmap.md`). Without a GPU a
/// dma-buf saves no copy, so nothing is lost. `chosen` is whether the session
/// already set [`GDK_DISABLE_ENV`], which still decides.
pub fn app_gdk_disable(chosen: bool, gl_renderer: Option<&str>) -> Option<&'static str> {
    (!chosen && gl_renderer.is_some_and(is_software_renderer)).then_some(GDK_DISABLE_DMABUF)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mesa_software_rasterizers_are_software() {
        assert!(is_software_renderer("llvmpipe (LLVM 23.1.0, 256 bits)"));
        assert!(is_software_renderer("softpipe"));
        assert!(!is_software_renderer("virgl (AMD Radeon Graphics)"));
        assert!(!is_software_renderer(
            "Mesa Intel(R) UHD Graphics 620 (KBL GT2)"
        ));
        assert!(!is_software_renderer("NVIDIA GeForce RTX 4070/PCIe/SSE2"));
    }

    #[test]
    fn applications_lose_dmabufs_only_on_software_gl_and_only_when_unset() {
        let llvmpipe = Some("llvmpipe (LLVM 23.1.7, 256 bits)");
        assert_eq!(app_gdk_disable(false, llvmpipe), Some("dmabuf"));
        assert_eq!(app_gdk_disable(true, llvmpipe), None);
        assert_eq!(
            app_gdk_disable(false, Some("virgl (AMD Radeon Graphics)")),
            None
        );
        assert_eq!(app_gdk_disable(false, None), None);
    }

    #[test]
    fn the_shell_gets_cairo_only_on_software_gl_and_only_when_unset() {
        let llvmpipe = Some("llvmpipe (LLVM 20.1.2, 256 bits)");
        assert_eq!(shell_gsk_renderer(false, llvmpipe), Some("cairo"));
        // A real GPU keeps GSK's own renderer.
        assert_eq!(
            shell_gsk_renderer(false, Some("Mesa Intel(R) UHD Graphics 620 (KBL GT2)")),
            None
        );
        // The session's own GSK_RENDERER (inherited by the shell) decides.
        assert_eq!(shell_gsk_renderer(true, llvmpipe), None);
        // No renderer string: the shell finds out for itself.
        assert_eq!(shell_gsk_renderer(false, None), None);
    }
}
