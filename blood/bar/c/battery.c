// Blood has no D-Bus package, so reading UPower takes C.
#include <dbus/dbus.h>
#include <stddef.h>
#include <stdint.h>

// The battery level in percent from UPower's display device, or -1 without one.
int32_t tbb_battery(void) {
    DBusError err;
    dbus_error_init(&err);
    DBusConnection *bus = dbus_bus_get(DBUS_BUS_SYSTEM, &err);
    if (!bus) { dbus_error_free(&err); return -1; }
    dbus_connection_set_exit_on_disconnect(bus, FALSE);
    DBusMessage *call = dbus_message_new_method_call("org.freedesktop.UPower",
        "/org/freedesktop/UPower/devices/DisplayDevice", "org.freedesktop.DBus.Properties", "Get");
    const char *iface = "org.freedesktop.UPower.Device", *prop = "Percentage";
    dbus_message_append_args(call, DBUS_TYPE_STRING, &iface, DBUS_TYPE_STRING, &prop, DBUS_TYPE_INVALID);
    DBusMessage *reply = dbus_connection_send_with_reply_and_block(bus, call, 200, &err);
    dbus_message_unref(call);
    int32_t percent = -1;
    if (reply) {
        DBusMessageIter it, var;
        if (dbus_message_iter_init(reply, &it) && dbus_message_iter_get_arg_type(&it) == DBUS_TYPE_VARIANT) {
            dbus_message_iter_recurse(&it, &var);
            if (dbus_message_iter_get_arg_type(&var) == DBUS_TYPE_DOUBLE) {
                double v;
                dbus_message_iter_get_basic(&var, &v);
                percent = (int32_t)(v + 0.5);
            }
        }
        dbus_message_unref(reply);
    }
    dbus_error_free(&err);
    dbus_connection_unref(bus);
    return percent;
}
