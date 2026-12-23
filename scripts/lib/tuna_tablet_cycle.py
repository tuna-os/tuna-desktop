"""What H-TABLET-CYCLE (scripts/tuna-hotplug-stress) expects of a tablet's
switch-monitor action, Mutter 51's `cycle_logical_monitors`: each connected
output in turn, then the span of them all, then round again."""


def check_cycle(press, outputs):
    """Press twice round. `press()` answers with the output the tablet is on
    afterwards, None for the span. Returns the order; raises unless a lap has
    every one of `outputs` and the span once and the next lap repeats it.
    The order itself is the compositor's."""
    lap = len(outputs) + 1
    order = [press() for _ in range(lap)]
    if sorted(order, key=str) != sorted([*outputs, None], key=str):
        raise RuntimeError(f"switch-monitor went to {order}, not each of {sorted(outputs)} and the span once")
    again = [press() for _ in range(lap)]
    if again != order:
        raise RuntimeError(f"switch-monitor's second lap went to {again}, the first to {order}")
    return order


def landing(rects, output, x, y):
    """Where the tablet's point (x, y), each 0..1, lands on the desktop:
    on `output`'s rect of `rects`, or over the extents of them all."""
    if output is None:
        return (x * max(r[0] + r[2] for r in rects.values()),
                y * max(r[1] + r[3] for r in rects.values()))
    left, top, width, height = rects[output]
    return left + x * width, top + y * height
