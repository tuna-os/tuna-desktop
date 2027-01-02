#!/bin/bash
# Boots the Blood desktop in a small QEMU virtual machine, with its own screen, mouse and keyboard:
# the server in --tty mode, on a real kernel, with nothing else running. Nothing on this computer
# is changed. Ubuntu: qemu-system-x86, busybox-static, zstd, foot, fonts-dejavu-core, and a
# readable kernel (sudo cp /boot/vmlinuz-$(uname -r) /tmp/vmlinuz; KERNEL=/tmp/vmlinuz ./run-vm.sh).
#   ./run-vm.sh              open a window on the machine's screen
#   ./run-vm.sh --build      only build the machine's files, into out/vm/
set -eu
# Blood builds for AVX2 processors unless told otherwise; generic runs on older ones too.
export BLOOD_CPU="${BLOOD_CPU:-generic}"
cd "$(dirname "$0")"
KVER=${KVER:-$(ls /lib/modules | sort -V | tail -1)}
KERNEL=${KERNEL:-/boot/vmlinuz-$KVER}
for p in wayland:server bar:bar launcher:launcher settings:settings notify:notify menu:menu; do
    blood build "${p%:*}.main" --release -o "out/tuna-blood-${p#*:}" >/dev/null
done
root=$PWD/out/vm/root
rm -rf out/vm
mkdir -p "$root"/{bin,proc,sys,dev,tmp,root,etc,opt/tuna,modules,usr/share/applications}

# A program or library, and what it loads, each at the path it has here.
take() {
    for f in "$@" $(ldd "$@" 2>/dev/null | grep -o '/[^ :]*' | grep -v preload | sort -u); do
        [ -e "$f" ] || continue
        case "$f" in "$PWD"/*|*/stops-python*) continue ;; esac
        mkdir -p "$root$(dirname "$f")"
        cp -Ln "$f" "$root$f" 2>/dev/null || true
    done
}
cp "$(command -v busybox)" "$root/bin/busybox"
ln -s busybox "$root/bin/sh"
cp out/tuna-blood-{server,bar,launcher,settings,notify,menu} "$root/opt/tuna/"
for program in out/tuna-blood-{server,bar,launcher,settings,notify,menu}; do
    for lib in $(ldd "$program" | grep -o '/[^ :]*' | grep -v stops-python); do take "$lib"; done
done
take "$(command -v foot)"
for d in /usr/share/fonts/truetype/dejavu /etc/fonts /usr/share/X11/xkb /usr/share/terminfo/f /usr/lib/locale/C.utf8; do
    [ -e "$d" ] && mkdir -p "$root$(dirname "$d")" && cp -rL "$d" "$root$(dirname "$d")/"
done
cp /usr/share/applications/org.codeberg.dnkl.foot.desktop "$root/usr/share/applications/" 2>/dev/null || true
cat > "$root/usr/share/applications/tuna-blood-settings.desktop" <<DESKTOP
[Desktop Entry]
Type=Application
Name=Settings
Exec=/opt/tuna/tuna-blood-settings
DESKTOP
echo 'root:x:0:0:root:/root:/bin/sh' > "$root/etc/passwd"

# The kernel modules for the machine's screen and input, in the order they load.
n=0
for module in virtio_gpu virtio_input; do
    for file in $(modprobe -D -S "$KVER" "$module" | awk '$1 == "insmod" {print $2}'); do
        name=$(basename "${file%.zst}")
        ls "$root"/modules/*-"$name" >/dev/null 2>&1 && continue
        n=$((n + 1))
        out=$root/modules/$(printf %02d $n)-$name
        case "$file" in *.zst) zstd -qd "$file" -o "$out" ;; *) cp "$file" "$out" ;; esac
    done
done

cat > "$root/init" <<'INIT'
#!/bin/sh
/bin/busybox --install -s /bin
mount -t proc proc /proc
mount -t sysfs sys /sys
mount -t devtmpfs dev /dev
mkdir -p /dev/pts /dev/shm
mount -t devpts devpts /dev/pts
mount -t tmpfs tmp /tmp
for m in /modules/*.ko; do insmod "$m"; done
sleep 1
export XDG_RUNTIME_DIR=/tmp HOME=/root LANG=C.UTF-8 SHELL=/bin/sh PATH=/bin:/usr/bin
cd /root
/opt/tuna/tuna-blood-server --tty > /tmp/server.log 2>&1
echo "server exit $?"
cat /tmp/server.log
poweroff -f
INIT
chmod +x "$root/init"
(cd "$root" && find . | busybox cpio -o -H newc 2>/dev/null | gzip -1) > out/vm/initramfs.gz
echo "built out/vm/initramfs.gz ($(du -h out/vm/initramfs.gz | cut -f1))"
[ "${1:-}" = "--build" ] && exit 0

# Blood builds for this computer's processor, so the machine has to have the same features.
accel=(-accel tcg -cpu max)
[ -w /dev/kvm ] && accel=(-accel kvm -cpu host)
exec qemu-system-x86_64 "${accel[@]}" -m 1024 -smp 2 -kernel "$KERNEL" -initrd out/vm/initramfs.gz \
    -append "console=ttyS0 quiet" -vga none -device virtio-gpu-pci,xres=1280,yres=800 \
    -device virtio-keyboard-pci -device virtio-tablet-pci -serial stdio "${@}"
