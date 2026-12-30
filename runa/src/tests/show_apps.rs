//! The dock's Show Apps picture (#3727), as Rune covers it before painting. What is drawn on
//! screen is `runa/docks`'s to check.

/// How many patches of side-by-side pixels there are.
fn blobs(mut lit: std::collections::HashSet<(i32, i32)>) -> usize {
    let mut blobs = 0;
    while let Some(&start) = lit.iter().next() {
        blobs += 1;
        lit.remove(&start);
        let mut next_to = vec![start];
        while let Some((x, y)) = next_to.pop() {
            for near in [(x + 1, y), (x - 1, y), (x, y + 1), (x, y - 1)] {
                if lit.remove(&near) {
                    next_to.push(near);
                }
            }
        }
    }
    blobs
}

#[test]
fn show_apps_icon_is_nine_dots_at_dock_sizes() {
    let icon = adw::icon::lookup("view-app-grid-symbolic").expect("Adwaita's icons");
    // The smallest a dock takes, the default, and the overview's.
    for size in [16, 48, 64] {
        let coverage = rune::text::icon_coverage_source(&icon, size);
        assert_eq!(coverage.len(), (size * size) as usize);
        let lit: std::collections::HashSet<_> = coverage
            .iter()
            .enumerate()
            .filter(|&(_, &alpha)| alpha > 127)
            .map(|(i, _)| ((i as u32 % size) as i32, (i as u32 / size) as i32))
            .collect();
        let pixels = lit.len();
        assert!(pixels * 4 < coverage.len(), "{size} px: {pixels} lit");
        assert_eq!(blobs(lit), 9, "{size} px");
    }
}
