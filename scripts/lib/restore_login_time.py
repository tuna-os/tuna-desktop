"""G-RESTORE-LOGIN-TIME's verdict on the receipt of scripts/tuna-restore-login-time-proof.

No time has a limit: the gate holds that both were measured and that all
ten saved windows came back where they were.
"""

APPS = 10


def problems(receipt):
    """Why the run proves nothing, or [] when it passes."""
    found = []
    saved = receipt.get("saved", {})
    logins = receipt.get("logins", {})
    if len(saved) != APPS:
        found.append(f"{len(saved)} of {APPS} apps were saved")
    for login, key in (("nothing_saved", "usable_seconds"), ("ten_apps", "usable_seconds"),
                       ("ten_apps", "tenth_window_seconds")):
        if not isinstance(logins.get(login, {}).get(key), float):
            found.append(f"{login}: {key} was not recorded")
    windows = logins.get("ten_apps", {}).get("windows", {})
    for app, rect in saved.items():
        if windows.get(app) != rect:
            found.append(f"{app}: saved at {rect}, came back at {windows.get(app)}")
    return found
