// corral_qemu_disk installs one digest-pinned Marlin image for the QEMU
// session-restore journey (#1632), inside the pinned Corral checkout. Unlike
// vm_release_disk it provisions the installed system: a throwaway root SSH key
// and the public fixture account. The image itself is not changed.
package main

import (
	"bufio"
	"fmt"
	"os"
	"regexp"
	"strings"

	"github.com/tuna-os/corral/pkg/bootc"
)

func fail(status int, message any) {
	fmt.Fprintln(os.Stderr, message)
	os.Exit(status)
}

func main() {
	if len(os.Args) != 6 || !regexp.MustCompile(`^ghcr\.io/tuna-os/marlin@sha256:[0-9a-f]{64}$`).MatchString(os.Args[1]) {
		fail(2, "usage: corral_qemu_disk ghcr.io/tuna-os/marlin@sha256:DIGEST NEW.raw SIZE KEY.pub USER <PASSWORD")
	}
	image, dest, size, keyPath, user := os.Args[1], os.Args[2], os.Args[3], os.Args[4], os.Args[5]
	if _, err := os.Lstat(dest); !os.IsNotExist(err) {
		fail(2, "destination must not exist")
	}
	key, err := os.ReadFile(keyPath)
	if err != nil {
		fail(1, err)
	}
	if !strings.HasPrefix(string(key), "ssh-ed25519 ") {
		fail(2, "KEY.pub must be an ed25519 public key")
	}
	password, err := bufio.NewReader(os.Stdin).ReadString('\n')
	if err != nil || password == "\n" {
		fail(2, "the account password is read from the first line of stdin")
	}
	hash, err := bootc.HashPassword(strings.TrimSuffix(password, "\n"))
	if err != nil {
		fail(1, err)
	}
	script, err := bootc.AccountProvisionScript(user, hash)
	if err != nil {
		fail(1, err)
	}
	_, err = (bootc.LocalBuilder{Sudo: true}).Build(bootc.BuildRequest{
		Image: image, Dest: dest, Size: size, SSHKey: string(key), ProvisionScript: script,
		// Published Marlin images ship sshd off, and LocalBuilder installs the
		// root key without turning it on; `corral wait` needs an SSH answer.
		Kargs: []string{"console=tty0", "console=ttyS0,115200n8", "systemd.wants=sshd.service"},
	}, func(message string) { fmt.Fprintln(os.Stderr, message) })
	if err != nil {
		fail(1, err)
	}
}
