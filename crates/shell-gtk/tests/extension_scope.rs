//! The standalone broker cannot link `tuna-shell-host`, so
//! `tuna_extension::scope` copies its extension scope. This crate links
//! both and keeps the copies equal.

use tuna_extension::scope;
use tuna_shell_host::app_scope;

#[test]
fn the_broker_and_shell_give_extensions_the_same_scope() {
    for id in ["org.tuna.extensions.Hello", "a-b", "a b/é", "x:y_z"] {
        assert_eq!(scope::escape(id), app_scope::escape(id));
        assert_eq!(
            scope::scope_name(id, 4242),
            app_scope::extension_scope_name(id, 4242)
        );
    }
    assert_eq!(scope::EXTENSION_MEMORY_MAX, app_scope::EXTENSION_MEMORY_MAX);
    assert_eq!(
        scope::EXTENSION_MEMORY_SWAP_MAX,
        app_scope::EXTENSION_MEMORY_SWAP_MAX
    );
    assert_eq!(scope::EXTENSION_TASKS_MAX, app_scope::EXTENSION_TASKS_MAX);
    assert_eq!(
        scope::EXTENSION_CPU_QUOTA_USEC,
        app_scope::EXTENSION_CPU_QUOTA_USEC
    );
    for cgroup in [
        "0::/user.slice/user-1000.slice/user@1000.service/session.slice/tuna-session-2-2563.scope\n",
        "0::/user.slice/user-1000.slice/session-2.scope",
        "",
    ] {
        assert_eq!(
            scope::in_session_slice(cgroup),
            app_scope::in_session_slice(cgroup)
        );
    }
}
