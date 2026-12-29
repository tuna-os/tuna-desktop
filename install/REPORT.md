# Ohio installation UX audit, 28–29 December 2026

**Bottom line: a new user cannot install Ohio today by following the public instructions.**

- The linked browser builder shows "No download yet" at the top, and my two attempts to build from it failed.
- The newest stable ISO from CI failed all 3 install attempts.
- The older published installer image (13 December) does install and reach first-boot setup, but nothing public lets a user get it for Ohio.

Times in screenshots are the VM clock (UTC). All screenshots are in [`shots/`](shots/); [`shots/times.log`](shots/times.log) has capture times.

## What was tested

| Medium | What it is | Result |
|---|---|---|
| **A. Stable CI ISO** `ohio-live-stable-20261228-5d0fbe5` (run 52366115949) | Newest stable build. An Actions artifact, so it needs a GitHub login. | Install fails (3 of 3) |
| **B. `ghcr.io/tuna-os/ohio-installer:ohio-tuna-20261213`** | The "published medium" named in the README | Installs, reboots, unlocks by TPM, reaches "About You" |
| **C. Browser builder** link from tunaos.org and the README | The documented route | No ISO produced |

A and B contain **two different installers**: A has `tuna-os/installer` (GNOME frontend, built 25 November); B has the `tunaOS` gnome-setup wizard.

VMs: KubeVirt on karnataka, q35, UEFI with Secure Boot **off**, 4 cores, 8 GiB, emulated TPM, 1280×800, virtio disks. Keyboard and pointer only, over VNC.

## Flow

### Getting the medium

1. [Download page](shots/web-01-download.png): "Build the Ohio ISO". Escape Hatch cannot write an Ohio stick. [Releases](shots/web-03-releases.png).
2. [Builder](shots/web-02-builder.png): warning "The default image is not available. No download yet." The Ohio reference is hidden under "Advanced settings".
3. [Check image](shots/web-04-after-check.png): [failed after several minutes](shots/web-05-check-10min.png).

### A. Stable ISO

| Step | Screenshot | Time / note |
|---|---|---|
| Boot menu | [a-00 t05](shots/a-00-boot-t05.png) | 5 s countdown, then black for about 45 s |
| First desktop: AI Assistant page over the overview | [a-00 t60](shots/a-00-boot-t60.png) | about 60 s |
| Keyring password prompt | [a-01](shots/a-01-live.png), [Escape](shots/a-02-after-escape.png) | seen on the one VM with network |
| Installer welcome, after Cancel | [a-03](shots/a-03-after-cancel.png) | [Tab order](shots/b-01-welcome-tab1.png), [Credits](shots/b-02-people.png), [About](shots/b-04-info.png) |
| Language | [c-01](shots/c-01-after-install-click.png), ["German"](shots/c-02-search-german.png), [de_DE](shots/c-04-de-selected.png) | |
| Keyboard, then Back | [c-05](shots/c-05-keyboard-de.png), [c-06](shots/c-06-kb-search.png), [Back](shots/c-07-back.png) | Back keeps choices |
| Time zone | [d-02](shots/d-02-step4.png), [search](shots/d-03-tz-search.png) | |
| Set up from phone | [with network](shots/d-04-tz-next.png), [no network](shots/n-05-kb.png) | the no-network message is clear |
| Disk | [two large](shots/p-02.png), [one too small](shots/s-11.png) | skipped when only one disk qualifies |
| Encryption | [d-06](shots/d-06-after-next-on-phone.png), [mismatch](shots/e-01-mismatch.png), [1 character](shots/e-02-short.png), [types](shots/e-03-dropdown.png) | |
| User | [f-01](shots/f-01.png), [bad username](shots/f-03-bad-username.png), [mismatch](shots/f-05-mismatch.png) | |
| Summary and Install | [top](shots/g-01.png), [bottom](shots/g-02-scrolled.png) | |
| Progress | [h-00](shots/h-00-after-install-click.png), [23%](shots/h-prog-11.png), [log](shots/h-log.png) | |
| Failure | [i-01](shots/i-01-failed.png), [log](shots/i-02-log.png), [error text](shots/i-13-log-h.png) | after about 5½, 5 and 3 min |

### B. Published installer image

| Step | Screenshot | Time / note |
|---|---|---|
| Live boot: wizard shown inside the overview | [e-00](shots/e-00-pub-boot.png) | under 2 min on a quiet host |
| Language, keyboard | [e-08](shots/e-08-relaunch.png), [e-09](shots/e-09-kb.png) | |
| Try or Install | [e-10](shots/e-10-page3.png) | |
| Disk, confirm | [e-11](shots/e-11-install-now.png), [e-12](shots/e-12-disk.png) | |
| Progress | [13%](shots/e-13-installing.png), [bootloader](shots/e-prog-06.png) | about 3 min |
| Recovery key | [e-prog-09](shots/e-prog-09.png), [QR](shots/e-14-qr.png) | |
| Complete | [e-16](shots/e-16.png) | |
| Reboot | [menu](shots/e-17-rebooting.png), [splash](shots/f-boot-04.png) | about 90 s to Setup; TPM unlocks, no prompt |
| First boot | [Bazaar opens](shots/f-boot-10.png), [Setup](shots/f-boot-14.png), [Privacy](shots/g1-setup1.png), [Time zone](shots/g3.png), [About You](shots/g8.png) | stopped here, see "Not covered" |

## Findings by severity

"New" means I found no matching issue or PR in a search of `tuna-os`. It is not proof that none exists.

### Blockers

**1. The stable ISO cannot install Ohio** (new; related: installer#542, #692)

![Installation failed](shots/i-01-failed.png)

- **Seen:** 3 failures: TPM + passphrase twice, no encryption once. The log ends with `Unencapsulating base: Importing commit: Commit object not found` ([shot](shots/i-13-log-h.png)).
- **Why it matters:** the disk has already been erased, and the user has nothing that boots.
- **Evidence on cause:** the ISO's `/etc/bootc-installer/images.json` correctly says `btrfs`, `composefs: true`, `systemd`. The installer shows XFS and runs `bootc install to-filesystem` without composefs. My **inference** is that the pinned GUI gets no image reference on Ohio live media (no `recipe.json`), so it never matches the catalog entry. I did not confirm this in the guest.
- **Why CI is green:** the install tests call `fisherman` over SSH with a hand-written recipe (`composeFsBackend: true`, `btrfs`) and never drive the GUI.
- **Fix:** in `tuna-os/ohio`, move `INSTALLER_OCI_DIGEST` (`ohio/Containerfile`) to a current bundle and confirm the recipe carries the catalog values. In `tuna-os/installer`, refuse to erase when no catalog entry matches. Make stable promotion require one GUI-driven install.

**2. The documented download route leads nowhere** (partly known: the README says the builder does not list Ohio; hold reason `installer-predates-tpm-fix`; iso-builder#664)

![Builder](shots/web-02a-builder-fold.png)

- **Seen:** the first message is "No download yet… installer is out of date… Choose another desktop". It refers to the builder's default image, not Ohio, but reads as if it were Ohio. My two headless Chromium builds failed, one on storage quota and one on a stalled layer download. Both may be specific to my setup. The fallback asks for Go 1.26 and a terminal.
- **Also, from reading the code and not verified:** a custom image gets no live overlay, so a browser-built Ohio ISO may contain no installer at all. Check this first.
- **Why it matters:** this is the only documented path for a new computer.
- **Fix:** `escape-hatch` (catalog and `iso-builder`): list Ohio with its installer image, so the page offers "Download the installer image". `ohio` README and tunaos.org: remove the link until it works.

**3. The published installer image is 15 days old and unreachable** (known gap: README; iso-builder#664/#665)

It is the only medium that installed, but it is dated 13 December and the builder and Escape Hatch do not offer it for Ohio. **Fix:** schedule `ohio` `image-installer.yml` with `publish`, and pin the result in the `escape-hatch` catalog.

### High

**4. The live session does not open on the installer** (related: ohio#425, closed; I did not check a build containing that change)

![AI Assistant first](shots/a-00-boot-t60.png)

- **Seen (A):** an "AI Assistant" first-login page, then ["Authentication required… keyring Login is locked"](shots/a-01-live.png) for a live user with no password. The installer is behind both.
- **Why it matters:** the user thinks the computer is already set up, or stops at a password that does not exist.
- **Fix:** `ohio/src/configure-live.sh`: mark every Initial Setup page done, and stop whatever opens the keyring. The installer should be the only window, outside the overview.

**5. No disk choice when only one disk qualifies; small disks are hidden** (new)

![No disks detected](shots/s-11.png)

- **Seen:** with a 16 GiB and a 64 GiB disk, the disk step was skipped and [`/dev/vdb` was chosen](shots/n-11.png). With only 16 GiB it says "No disks detected", after six earlier steps.
- **Why it matters:** someone with two drives may not expect which one is erased; the summary is the only warning. "No disks" sounds like a driver fault.
- **Fix:** `tuna-os/installer` `defaults/disk.py`: always show the disk page; list small disks greyed out with "16 GiB, needs 50 GiB". State the 50 GiB minimum on the download page and on welcome.

**6. Language can only be found by locale code, and the installer stays in English** (cosmic variant was installer#519, closed)

![Language codes](shots/c-01-after-install-click.png)

- **Seen:** rows read `aa_DJ.UTF-8`; searching ["German" finds nothing](shots/c-02-search-german.png); nothing is preselected; choosing `de_DE` [changes no text](shots/c-05-keyboard-de.png). Keyboard search "us" [lists Abkhazian first](shots/n-04-lang.png).
- **Why it matters:** people who do not read English cannot find their language.
- **Fix:** `tuna-os/installer`: show native and English names (as medium B does), preselect one, switch the UI language immediately, rank exact keyboard matches first.

**7. Password errors are shown by colour only, and a 1-character disk passphrase is accepted** (new)

![Mismatch](shots/e-01-mismatch.png)

- **Seen:** a mismatch gives a red field and a greyed Next, no text. Passphrase `a` [enables Next](shots/e-02-short.png).
- **Why it matters:** fails WCAG 1.4.1 for colour-blind and screen-reader users; a 1-character key protects nothing.
- **Fix:** `tuna-os/installer` encryption and user pages: "Passwords do not match" under the field, and a minimum length for the passphrase.

**8. The encryption page contradicts itself** (new)

![Encryption](shots/d-06-after-next-on-phone.png)

"You'll type it at every boot" sits beside "Automatic unlock, passphrase as fallback". There is also a second "Encryption type" menu with [`No encryption`, `Passphrase`, `TPM`, `TPM + passphrase`](shots/e-03-dropdown.png). **Fix:** one control with three plain choices, each with one sentence about what happens at boot.

**9. The failure screen does not help, and "Try Again" erases again at once** (new)

![Log](shots/i-02-log.png)

The log mixes JSON and shell commands and does not wrap, so the reason is off-screen. "Try Again" [started installing](shots/j-01-tryagain.png) with no summary or confirmation. **Fix:** show a one-line reason and an error code, wrap the log, offer "Save log", and return to the summary on retry.

### Medium

| # | Finding | Why it matters | Fix (`tuna-os/installer` unless noted) | Shot | Known? |
|---|---|---|---|---|---|
| 10 | "Installation Video Coming Soon! … Rawr." placeholder | Looks unfinished during the riskiest step | Remove the card or show real content | [h-00](shots/h-00-after-install-click.png) | new |
| 11 | Stuck at 23% while "time remaining" rose from 3 to 13 min | Looks hung; the user may power off | Show per-step progress; drop the estimate when it is unreliable | [h-prog-11](shots/h-prog-11.png) | new |
| 12 | "Installs to unknown", "serial number unknown", "fisherman checks it again", "no bootc here can answer" | Alarming jargon at the erase decision | Plain disk name and size; move the rest to the log | [g-02](shots/g-02-scrolled.png) | new |
| 13 | Install button is below the fold; Next is absent on the summary | Easy to think the wizard is stuck | Pin the primary button in the header or footer | [g-01](shots/g-01.png) | new |
| 14 | Two-disk page: checkboxes, `/dev/vdX` as names, Next stays grey until "Use Entire Disk" below the fold | Unclear which disk, and how to continue | Radio rows with model, size, contents; one button | [p-04](shots/p-04.png) | new |
| 15 | XFS chosen on an image whose catalog says btrfs | Not what Ohio is configured for | Part of #1 | [g-01](shots/g-01.png) | installer#542, #692 |
| 16 | (B) Bazaar opens by itself over first-boot Setup | Distracts during account creation | `ohio`: do not start Bazaar before setup is done | [f-boot-10](shots/f-boot-10.png) | related ohio#259, closed |
| 17 | (B) Erase confirmation does not name the disk, and the button is not red | Last chance to catch the wrong drive | `tunaOS` gnome-setup patches: name, size, destructive style | [e-12](shots/e-12-disk.png) | new |
| 18 | (B) Encryption is applied with no choice or explanation before the recovery key; "Complete" does not say to remove the USB stick | Surprise key; may boot the stick again | Say so on the confirm page; add "remove the USB stick" | [key](shots/e-prog-09.png), [done](shots/e-16.png) | new |
| 19 | (B) Live wizard appears as a thumbnail in the overview, titled only "Welcome" | Does not read as an installer | Open it focused and titled "Install Ohio" | [e-00](shots/e-00-pub-boot.png) | new |

### Low

- Time zone: nothing preselected, Next works with none chosen, "Toronto" also lists [Western Sahara](shots/d-03-tz-search.png).
- ["Credits: Data not available"](shots/b-02-people.png). The installer's dock icon is a [boot emoji](shots/n-01-nonet-live.png).
- The password strength row [appears between the two fields](shots/f-04-mismatch.png) and pushes "Confirm" down while you type.
- (B) The heading reads ["Welcome Ohio"](shots/e-10-page3.png), without "to".

## Accessibility basics

- **Good:** focus rings are visible on [welcome](shots/b-01-welcome-tab1.png). Enter starts the install flow. Super+Alt+S is advertised and [turns on the accessibility indicator](shots/p-01.png).
- **Poor (A):** the language page starts with no focus and typing does nothing; it took about 7 Tabs to reach search ([shot](shots/s-08-down.png)). Errors rely on colour (#7). Header and log buttons are icon-only. Hint text is small light grey.
- **Not checked:** speech output (no sound card), screen-reader labels, high contrast, large text, contrast ratios.

## What works well

Back keeps choices; the username error is specific; the no-network phone-setup message is clear; the failure screen says honestly that the disk was changed. Medium B has readable language names, a clear disk picker, no close button during install, a recovery key with QR, and a clean TPM unlock.

## Not covered

| Not covered | Why |
|---|---|
| Account password mismatch, desktop after first boot (B) | The host ran low on disk and evicted the VM, losing the installed disk. A second try was stopped by my disk guard. |
| Recovery-key or passphrase prompt at boot (LUKS fallback) | Needs a TPM reset, which in this setup also discards the disk. A never installed. |
| A full keyboard-only install | Only welcome and language were driven by keyboard. |
| No-network install through to completion | Done on A only, which fails for the reason in #1. |
| Secure Boot on, real hardware, Wi-Fi, NVIDIA, dual boot | Out of reach of these VMs. The README documents key enrolment for Secure Boot. |
| Escape Hatch app, `bootc switch`, testing ISO | Escape Hatch cannot write Ohio; switching is not a new-user install. The testing ISO's source pins the same installer as A, but I did not boot it. |
| Cancel during install | Not exercised. |

## Cleanup, and a warning about karnataka

- All `ux-install-*` VMs and PVCs are deleted, and `~/ux-install` and the Playwright browsers I downloaded are removed. I did not touch other VMs. Nothing was filed, committed or changed in any repo.
- **karnataka's `/var` hit 100% (0 bytes free) around 03:55 UTC, after my files were gone.** By 04:04 it had recovered: about 110 GB free at the previous check, and `virt-handler` ready again (1 of 1). The largest thing I saw was `/var/lib/tuna-ci-scratch/build-targets` (343 GB); my size scan was cut off, so there may be more. The node can still fill up again.
- **My test files contributed to disk pressure earlier:** ISOs and VM disks on a shared node. Kubelet evicted my VM, and while I was cleaning up, other pods (`virt-handler`, the CI and konflux scratch provisioners) were evicted for disk pressure. Another agent's `ux-onboard-*` builder pod also showed `Error` during an earlier low-space spell; I do not know whether that was caused by it. Please check that node and that job.
