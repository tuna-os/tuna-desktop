# Runa Tuna: specs

Specs for the shell on Rune, the default shell by the owner's decision of 2026-12-26 ([ADR 0027](../../adr/0027-rune-shell.md#the-switch)). Why: [RFC 0001](../../rfc/0001-runa-tuna.md) and
[ADR 0029](../../adr/0029-runa-tuna-proof-of-concept.md). How to run it:
[runa/README.md](../../../runa/README.md). What is left to do: epic
[#2570](https://github.com/tuna-os/tuna-desktop/issues/2570).

- [architecture.md](architecture.md): threads, state, commands, surfaces and dependencies
- [surfaces.md](surfaces.md): what each surface does, and what is missing against the GTK shell
- [parity.md](parity.md): how looks are measured, the results, and how to improve one
- [lock-screen.md](lock-screen.md): how the lock screen works, and what it has to guarantee
- [prompts.md](prompts.md): passwords and permission for other programs, and what they have to
  guarantee
- [gpu.md](gpu.md): measuring on a real GPU, here and in CI
- [rune-issues.md](rune-issues.md): the reports to Rune, with their links
