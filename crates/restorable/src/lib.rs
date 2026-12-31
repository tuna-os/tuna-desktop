//! App state across logout and login, with `GtkRestorable`
//! (docs/design/session-restore.md).
//!
//! Only the patched GTK (`patches/gtk-session-restore`) has that API and
//! gtk4-rs has no bindings for it, so it is looked up at run time: one
//! binary runs on both, and on stock GTK [`enable`] returns `None` and
//! [`window`] builds a plain window.
//!
//! GTK only saves objects that implement the interface, so [`window`]
//! registers a subtype of the window's type that does and forwards to the
//! app's [`Hooks`]. The state is strings by key.

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::ffi::{c_char, c_int, c_void, CStr, CString};
use std::rc::Rc;

use glib::gobject_ffi;
use glib::object::IsClass;
use glib::prelude::*;
use glib::translate::{from_glib, from_glib_full, IntoGlib, ToGlibPtr};
use gtk4 as gtk;
use gtk4::prelude::*;

/// What a window holds that should come back.
pub type State = BTreeMap<String, String>;

/// An app's side of saving and restoring one window.
pub struct Hooks {
    /// The window's state now.
    pub save: Box<dyn Fn() -> State>,
    /// Put a saved state back. Only called after a logout or a crash,
    /// never on an ordinary launch.
    pub restore: Box<dyn Fn(&State)>,
    /// The keys `restore` wants.
    pub keys: &'static [&'static str],
}

/// The patched GTK's functions.
type GetType = unsafe extern "C" fn() -> glib::ffi::GType;
type Insert = unsafe extern "C" fn(*mut c_void, *const c_char, *mut glib::ffi::GVariant);
type Lookup = unsafe extern "C" fn(
    *mut c_void,
    *const c_char,
    *const glib::ffi::GVariantType,
) -> *mut glib::ffi::GVariant;
type Reason = unsafe extern "C" fn(*mut c_void) -> c_int;

/// The patched GTK's functions.
#[derive(Clone, Copy)]
struct Api {
    restorable_type: GetType,
    insert: Insert,
    lookup: Lookup,
    reason: Reason,
}

impl Api {
    /// The functions, if the GTK this process runs on has all of them.
    fn load() -> Option<Api> {
        fn symbol(name: &CStr) -> Option<*mut c_void> {
            // SAFETY: looks a name up among the loaded libraries.
            let found = unsafe { libc::dlsym(libc::RTLD_DEFAULT, name.as_ptr()) };
            (!found.is_null()).then_some(found)
        }
        // SAFETY: each symbol has the type the patched GTK declares for it.
        unsafe {
            Some(Api {
                restorable_type: std::mem::transmute::<*mut c_void, GetType>(symbol(
                    c"gtk_restorable_get_type",
                )?),
                insert: std::mem::transmute::<*mut c_void, Insert>(symbol(
                    c"gtk_save_context_insert_value",
                )?),
                lookup: std::mem::transmute::<*mut c_void, Lookup>(symbol(
                    c"gtk_restore_context_lookup_value",
                )?),
                reason: std::mem::transmute::<*mut c_void, Reason>(symbol(
                    c"gtk_restore_context_get_reason",
                )?),
            })
        }
    }
}

/// Session restore, on a GTK that has it.
#[derive(Clone)]
pub struct Restore {
    api: Api,
    /// Whether this run has built a window.
    built: Rc<Cell<bool>>,
}

/// Turn on saving for `app`, before it runs. `build` must build the app's
/// window when there is none. `None`, having done nothing, on stock GTK.
pub fn enable<A: IsA<gtk::Application>>(app: &A, build: impl Fn(&A) + 'static) -> Option<Restore> {
    let api = Api::load()?;
    let app_ref = app.upcast_ref::<gtk::Application>();
    app_ref.find_property("support-save")?;
    app_ref.set_property("support-save", true);
    let built = Rc::new(Cell::new(false));
    let weak = app.downgrade();
    app_ref.connect_local("restore-window", false, move |_| {
        if let Some(app) = weak.upgrade() {
            if app
                .upcast_ref::<gtk::Application>()
                .active_window()
                .is_none()
            {
                build(&app);
            }
        }
        None
    });
    // GTK saves on the way out. A run with no window (a search provider
    // answering the overview) would replace the saved state with nothing.
    let seen = built.clone();
    app_ref.connect_shutdown(move |app| {
        if !seen.get() {
            app.set_property("support-save", false);
        }
    });
    Some(Restore { api, built })
}

/// A new `W`, saved and restored through `hooks` when `restore` is some.
pub fn window<W: IsA<gtk::Window> + IsA<glib::Object> + IsClass>(
    restore: Option<&Restore>,
    hooks: Hooks,
) -> W {
    match restore {
        Some(restore) => {
            restore.built.set(true);
            // SAFETY: `api` holds the running GTK's own functions.
            let object = unsafe { restorable_object(restore.api, W::static_type(), hooks) };
            object
                .downcast()
                .unwrap_or_else(|_| unreachable!("a subtype of W"))
        }
        None => glib::Object::new::<W>(),
    }
}

/// `GtkRestorableInterface`, as patches/gtk-session-restore declares it.
#[repr(C)]
struct Iface {
    parent: gobject_ffi::GTypeInterface,
    get_delegate: Option<unsafe extern "C" fn()>,
    save_state: Option<unsafe extern "C" fn(*mut gobject_ffi::GObject, *mut c_void)>,
    save_state_async: Option<unsafe extern "C" fn()>,
    save_state_finish: Option<unsafe extern "C" fn()>,
    restore_state: Option<unsafe extern "C" fn(*mut gobject_ffi::GObject, *mut c_void)>,
    restore_state_async: Option<unsafe extern "C" fn()>,
    restore_state_finish: Option<unsafe extern "C" fn()>,
    check_state_dirty:
        Option<unsafe extern "C" fn(*mut gobject_ffi::GObject) -> glib::ffi::gboolean>,
}

/// What an instance of the subtype carries.
struct Attached {
    api: Api,
    hooks: Hooks,
    saved: RefCell<State>,
}

const ATTACHED: &str = "tuna-restorable";

/// # Safety
/// `object` is a live instance made by [`restorable_object`].
unsafe fn attached<'a>(object: *mut gobject_ffi::GObject) -> Option<&'a Attached> {
    let key = CString::new(ATTACHED).ok()?;
    let data = gobject_ffi::g_object_get_data(object, key.as_ptr());
    (data as *const Attached).as_ref()
}

unsafe extern "C" fn save_state(object: *mut gobject_ffi::GObject, context: *mut c_void) {
    let Some(attached) = attached(object) else {
        return;
    };
    let state = (attached.hooks.save)();
    for (key, value) in &state {
        let Ok(key) = CString::new(key.as_str()) else {
            continue;
        };
        let value = value.to_variant();
        // The context takes its own reference.
        (attached.api.insert)(context, key.as_ptr(), value.to_glib_none().0);
    }
    attached.saved.replace(state);
}

unsafe extern "C" fn restore_state(object: *mut gobject_ffi::GObject, context: *mut c_void) {
    let Some(attached) = attached(object) else {
        return;
    };
    // GtkRestoreReason: pristine, launch, recover, restore.
    if (attached.api.reason)(context) < 2 {
        return;
    }
    let mut state = State::new();
    for key in attached.hooks.keys {
        let Ok(c_key) = CString::new(*key) else {
            continue;
        };
        let found = (attached.api.lookup)(
            context,
            c_key.as_ptr(),
            glib::VariantTy::STRING.to_glib_none().0,
        );
        if found.is_null() {
            continue;
        }
        let found: glib::Variant = from_glib_full(found);
        if let Some(value) = found.str() {
            state.insert((*key).to_owned(), value.to_owned());
        }
    }
    (attached.hooks.restore)(&state);
}

unsafe extern "C" fn check_state_dirty(object: *mut gobject_ffi::GObject) -> glib::ffi::gboolean {
    attached(object)
        .is_some_and(|a| (a.hooks.save)() != *a.saved.borrow())
        .into_glib()
}

unsafe extern "C" fn iface_init(iface: glib::ffi::gpointer, _: glib::ffi::gpointer) {
    let iface = &mut *(iface as *mut Iface);
    iface.save_state = Some(save_state);
    iface.restore_state = Some(restore_state);
    iface.check_state_dirty = Some(check_state_dirty);
}

/// `parent`'s subtype that implements the interface, registered once.
unsafe fn subtype(parent: glib::Type, interface: glib::Type) -> glib::Type {
    let name = format!("TunaRestorable_{}", parent.name());
    if let Some(found) = glib::Type::from_name(&name) {
        return found;
    }
    let mut query: gobject_ffi::GTypeQuery = std::mem::zeroed();
    gobject_ffi::g_type_query(parent.into_glib(), &mut query);
    let name = CString::new(name).expect("a type name has no NUL");
    let new = gobject_ffi::g_type_register_static_simple(
        parent.into_glib(),
        name.as_ptr(),
        query.class_size,
        None,
        query.instance_size,
        None,
        0,
    );
    let info = gobject_ffi::GInterfaceInfo {
        interface_init: Some(iface_init),
        interface_finalize: None,
        interface_data: std::ptr::null_mut(),
    };
    gobject_ffi::g_type_add_interface_static(new, interface.into_glib(), &info);
    from_glib(new)
}

unsafe fn restorable_object(api: Api, parent: glib::Type, hooks: Hooks) -> glib::Object {
    let interface: glib::Type = from_glib((api.restorable_type)());
    let object = glib::Object::with_type(subtype(parent, interface));
    object.set_data(
        ATTACHED,
        Attached {
            api,
            hooks,
            saved: RefCell::default(),
        },
    );
    object
}

#[cfg(test)]
mod tests;
