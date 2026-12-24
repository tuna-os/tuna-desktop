# Named features

One file per feature: `<name>.rs`, where `<name>` is the name on the wire. The
build finds the files, so adding one edits no list. The steps are in the
[API stability policy](../../../../docs/api-stability.md#shell-control-protocol-tuna-shell-control),
the reasons in
[ADR 0026](../../../../docs/adr/0026-shell-control-named-features.md).

```rust
//! What the feature is for, who sends it and when.

use serde::{Deserialize, Serialize};

/// Never change a shipped payload: a new shape is a new feature.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExampleLevel {
    pub percent: u8,
}

impl crate::Feature for ExampleLevel {
    const NAME: &'static str = "example_level";

    fn is_valid(&self) -> bool {
        self.percent <= 100
    }
}
```

`cargo fmt` does not reach these files, because generated code declares them.
`just fmt` formats them and `just fmt-check` and CI check them.
