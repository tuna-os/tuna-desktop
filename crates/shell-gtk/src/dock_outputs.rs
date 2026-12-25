//! Which outputs get a dock. Runa, the shell in `runa/`, compiles this file too.

/// The outputs that get a dock, primary first: every one with
/// `multi-monitor`, else the one `preferred-monitor-by-connector` names
/// (`primary`, or a connector that is not connected, is the primary).
/// `outputs` are `(connector, primary)`.
pub fn dock_outputs(multi: bool, preferred: &str, outputs: &[(String, bool)]) -> Vec<String> {
    let primary = outputs
        .iter()
        .find(|(_, p)| *p)
        .or(outputs.first())
        .map(|(name, _)| name.clone());
    let Some(primary) = primary else {
        return Vec::new();
    };
    if multi {
        let mut all = vec![primary.clone()];
        all.extend(
            outputs
                .iter()
                .map(|(n, _)| n.clone())
                .filter(|n| *n != primary),
        );
        return all;
    }
    if preferred != "primary" && outputs.iter().any(|(n, _)| n == preferred) {
        vec![preferred.to_owned()]
    } else {
        vec![primary]
    }
}
