//! The system calls a sandboxed process is refused, as the classic BPF
//! program `bwrap --seccomp` loads. Namespaces do not cover these: the
//! kernel keyring the session was started with is inherited, vsock ignores
//! network namespaces, and io_uring opens sockets that no filter sees.

const LOAD: u16 = (libc::BPF_LD | libc::BPF_W | libc::BPF_ABS) as u16;
const JUMP_EQ: u16 = (libc::BPF_JMP | libc::BPF_JEQ | libc::BPF_K) as u16;
#[cfg(target_arch = "x86_64")]
const JUMP_GE: u16 = (libc::BPF_JMP | libc::BPF_JGE | libc::BPF_K) as u16;
const RETURN: u16 = (libc::BPF_RET | libc::BPF_K) as u16;

/// `AUDIT_ARCH_*` of the only system call table a process may use.
#[cfg(target_arch = "x86_64")]
const ARCH: u32 = 0xc000_003e;
#[cfg(target_arch = "aarch64")]
const ARCH: u32 = 0xc000_00b7;
#[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
compile_error!("tuna-agent-screen has no system call filter for this architecture");

// Offsets in `struct seccomp_data`; both architectures are little endian.
const NUMBER: u32 = 0;
const ARCHITECTURE: u32 = 4;
const FIRST_ARGUMENT: u32 = 16;

const DENIED: &[(libc::c_long, i32)] = &[
    (libc::SYS_add_key, libc::EPERM),
    (libc::SYS_keyctl, libc::EPERM),
    (libc::SYS_request_key, libc::EPERM),
    (libc::SYS_io_uring_setup, libc::ENOSYS),
    (libc::SYS_io_uring_enter, libc::ENOSYS),
    (libc::SYS_io_uring_register, libc::ENOSYS),
    (libc::SYS_bpf, libc::EPERM),
    (libc::SYS_perf_event_open, libc::EPERM),
    (libc::SYS_syslog, libc::EPERM),
    (libc::SYS_userfaultfd, libc::EPERM),
];

/// Unix and netlink sockets, and IP in the sandbox's own empty network.
const FAMILIES: &[i32] = &[
    libc::AF_UNIX,
    libc::AF_INET,
    libc::AF_INET6,
    libc::AF_NETLINK,
];

fn refuse(errno: i32) -> u32 {
    libc::SECCOMP_RET_ERRNO | errno as u32
}

/// The program, as the array of `struct sock_filter` the kernel reads.
pub fn program() -> Vec<u8> {
    let mut code = Vec::new();
    let mut op = |op: u16, yes: u8, no: u8, value: u32| {
        code.extend_from_slice(&op.to_ne_bytes());
        code.extend_from_slice(&[yes, no]);
        code.extend_from_slice(&value.to_ne_bytes());
    };
    op(LOAD, 0, 0, ARCHITECTURE);
    op(JUMP_EQ, 1, 0, ARCH);
    op(RETURN, 0, 0, libc::SECCOMP_RET_KILL_PROCESS);
    op(LOAD, 0, 0, NUMBER);
    // The x32 table has the same architecture and other numbers.
    #[cfg(target_arch = "x86_64")]
    {
        op(JUMP_GE, 0, 1, 0x4000_0000);
        op(RETURN, 0, 0, refuse(libc::ENOSYS));
    }
    for (number, errno) in DENIED {
        op(JUMP_EQ, 0, 1, *number as u32);
        op(RETURN, 0, 0, refuse(*errno));
    }
    let families = FAMILIES.len() as u8;
    op(JUMP_EQ, 0, families + 2, libc::SYS_socket as u32);
    op(LOAD, 0, 0, FIRST_ARGUMENT);
    for (at, family) in (0u8..).zip(FAMILIES) {
        op(JUMP_EQ, families - at, 0, *family as u32);
    }
    op(RETURN, 0, 0, refuse(libc::EAFNOSUPPORT));
    op(RETURN, 0, 0, libc::SECCOMP_RET_ALLOW);
    code
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What the kernel would return for a system call.
    fn evaluate(arch: u32, number: u32, argument: u32) -> u32 {
        let program = program();
        let word = |at: usize| u32::from_ne_bytes(program[at..at + 4].try_into().unwrap());
        let (mut at, mut value) = (0, 0);
        loop {
            let base = at * 8;
            let op = u16::from_ne_bytes([program[base], program[base + 1]]);
            let (yes, no) = (program[base + 2] as usize, program[base + 3] as usize);
            let k = word(base + 4);
            at += 1;
            match op {
                LOAD => {
                    value = match k {
                        NUMBER => number,
                        ARCHITECTURE => arch,
                        FIRST_ARGUMENT => argument,
                        _ => panic!("loads {k}"),
                    }
                }
                JUMP_EQ => at += if value == k { yes } else { no },
                RETURN => return k,
                _ => at += if value >= k { yes } else { no },
            }
        }
    }

    #[test]
    fn the_filter_refuses_keys_io_uring_and_other_socket_families() {
        let call =
            |number: libc::c_long, argument: i32| evaluate(ARCH, number as u32, argument as u32);
        for (number, errno) in DENIED {
            assert_eq!(call(*number, 0), refuse(*errno), "{number}");
        }
        for family in FAMILIES {
            assert_eq!(call(libc::SYS_socket, *family), libc::SECCOMP_RET_ALLOW);
        }
        for family in [libc::AF_VSOCK, libc::AF_PACKET, libc::AF_BLUETOOTH, -1] {
            assert_eq!(call(libc::SYS_socket, family), refuse(libc::EAFNOSUPPORT));
        }
        assert_eq!(call(libc::SYS_read, 0), libc::SECCOMP_RET_ALLOW);
        assert_eq!(evaluate(0x4000_0003, 0, 0), libc::SECCOMP_RET_KILL_PROCESS);
        #[cfg(target_arch = "x86_64")]
        assert_eq!(call(0x4000_0000 + 41, 1), refuse(libc::ENOSYS));
    }
}
