//! The wiring on stock GTK: a stand-in interface with `GtkRestorable`'s
//! layout and stand-in contexts, driven through the registered vfuncs.

use super::*;
use gtk4::gio;

#[derive(Default)]
struct Context {
    state: BTreeMap<String, glib::Variant>,
    reason: c_int,
}

unsafe extern "C" fn stand_in_type() -> glib::ffi::GType {
    static TYPE: std::sync::OnceLock<glib::ffi::GType> = std::sync::OnceLock::new();
    *TYPE.get_or_init(|| {
        gobject_ffi::g_type_register_static_simple(
            gobject_ffi::G_TYPE_INTERFACE,
            c"TunaStandInRestorable".as_ptr(),
            std::mem::size_of::<Iface>() as u32,
            None,
            0,
            None,
            0,
        )
    })
}

unsafe extern "C" fn insert(context: *mut c_void, key: *const c_char, v: *mut glib::ffi::GVariant) {
    let context = &mut *(context as *mut Context);
    let key = CStr::from_ptr(key).to_string_lossy().into_owned();
    context
        .state
        .insert(key, glib::translate::from_glib_none(v));
}

unsafe extern "C" fn lookup(
    context: *mut c_void,
    key: *const c_char,
    _: *const glib::ffi::GVariantType,
) -> *mut glib::ffi::GVariant {
    let context = &*(context as *mut Context);
    let key = CStr::from_ptr(key).to_string_lossy();
    context
        .state
        .get(key.as_ref())
        .filter(|v| v.str().is_some())
        .map_or(std::ptr::null_mut(), |v| v.to_glib_full())
}

unsafe extern "C" fn reason(context: *mut c_void) -> c_int {
    (*(context as *mut Context)).reason
}

const API: Api = Api {
    restorable_type: stand_in_type,
    insert,
    lookup,
    reason,
};

struct Window {
    object: glib::Object,
    page: Rc<RefCell<String>>,
    restored: Rc<RefCell<Vec<State>>>,
}

fn window() -> Window {
    let page = Rc::new(RefCell::new(String::new()));
    let restored = Rc::new(RefCell::new(Vec::new()));
    let (from, to) = (page.clone(), restored.clone());
    let hooks = Hooks {
        save: Box::new(move || State::from([("page".into(), from.borrow().clone())])),
        restore: Box::new(move |state| to.borrow_mut().push(state.clone())),
        keys: &["page", "absent"],
    };
    let object = restorable_object(API, glib::Object::static_type(), hooks);
    Window {
        object,
        page,
        restored,
    }
}

impl Window {
    fn iface(&self) -> &Iface {
        unsafe {
            let class = (*(self.object.as_ptr() as *mut gobject_ffi::GTypeInstance)).g_class;
            let iface = gobject_ffi::g_type_interface_peek(class as *mut _, stand_in_type());
            &*(iface as *const Iface)
        }
    }

    fn call(
        &self,
        vfunc: Option<unsafe extern "C" fn(*mut gobject_ffi::GObject, *mut c_void)>,
        context: &mut Context,
    ) {
        let context = context as *mut Context as *mut c_void;
        unsafe { vfunc.expect("set")(self.object.as_ptr(), context) }
    }

    fn dirty(&self) -> bool {
        let check = self.iface().check_state_dirty.expect("set");
        unsafe { check(self.object.as_ptr()) != 0 }
    }
}

#[test]
fn stock_gtk_has_no_api_so_the_helper_is_inactive() {
    assert!(!available());
}

#[test]
fn state_saved_through_the_interface_comes_back_after_a_logout_or_crash() {
    let before = window();
    *before.page.borrow_mut() = "dock".into();
    assert!(before.dirty());
    let mut context = Context::default();
    before.call(before.iface().save_state, &mut context);
    assert!(!before.dirty());

    for reason in [2, 3] {
        context.reason = reason;
        let after = window();
        after.call(after.iface().restore_state, &mut context);
        assert_eq!(
            *after.restored.borrow(),
            [State::from([("page".into(), "dock".into())])]
        );
    }
}

#[test]
fn what_a_window_carries_goes_with_it() {
    let before = ATTACHED.with(|all| all.borrow().len());
    let first = window();
    assert_eq!(ATTACHED.with(|all| all.borrow().len()), before + 1);
    drop(first);
    assert_eq!(ATTACHED.with(|all| all.borrow().len()), before);
}

#[test]
fn an_ordinary_launch_restores_nothing() {
    let mut context = Context {
        state: BTreeMap::from([("page".into(), "dock".to_variant())]),
        reason: 1,
    };
    let after = window();
    after.call(after.iface().restore_state, &mut context);
    assert!(after.restored.borrow().is_empty());
}

/// Two first windows of one type at once register its subtype once, and
/// neither sees it before it has the interface.
#[test]
fn windows_built_at_once_share_one_complete_subtype() {
    for parent in [
        gio::Menu::static_type(),
        gio::Cancellable::static_type(),
        gio::SimpleActionGroup::static_type(),
    ] {
        let start = std::sync::Arc::new(std::sync::Barrier::new(16));
        let threads: Vec<_> = (0..16)
            .map(|_| {
                let start = start.clone();
                std::thread::spawn(move || {
                    let hooks = Hooks {
                        save: Box::new(State::new),
                        restore: Box::new(|_| {}),
                        keys: &[],
                    };
                    start.wait();
                    let object = restorable_object(API, parent, hooks);
                    let interface: glib::Type = unsafe { from_glib(stand_in_type()) };
                    assert!(object.type_().is_a(interface));
                })
            })
            .collect();
        for thread in threads {
            thread.join().expect("a window");
        }
    }
}
