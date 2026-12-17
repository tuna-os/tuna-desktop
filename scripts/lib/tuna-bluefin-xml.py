#!/usr/bin/env python3
"""Write a GNOME timed-slideshow XML shaped like Bluefin's month files.

usage: tuna-bluefin-xml.py PATH DAY NIGHT OFFSET STATIC_DAY TRANSITION STATIC_NIGHT

Bluefin's /usr/share/backgrounds/bluefin/MM-bluefin.xml: a <starttime>, a
day <static>, a day-to-night <transition type="overlay">, a night <static>
and the night-to-day overlay (November's has no transitions: pass 0). The
start time is OFFSET seconds before now in local time, which places "now"
in a chosen phase of the cycle.
"""
import sys
import time


def main() -> None:
    path, day, night, offset, static_day, transition, static_night = sys.argv[1:8]
    start = time.localtime(time.time() - float(offset))
    fields = [
        ("year", start.tm_year),
        ("month", start.tm_mon),
        ("day", start.tm_mday),
        ("hour", start.tm_hour),
        ("minute", start.tm_min),
        ("second", start.tm_sec),
    ]
    when = "".join(f"\t\t<{name}>{value}</{name}>\n" for name, value in fields)
    overlay = float(transition) > 0

    def static(picture: str, duration: str) -> str:
        return (
            f"\t<static>\n\t\t<file>{picture}</file>\n"
            f"\t\t<duration>{duration}</duration>\n\t</static>\n\n"
        )

    def fade(source: str, target: str) -> str:
        return (
            f'\t<transition type="overlay">\n\t\t<duration>{transition}</duration>\n'
            f"\t\t<from>{source}</from>\n\t\t<to>{target}</to>\n\t</transition>\n\n"
        )

    xml = f"<background>\n\t<starttime>\n{when}\t</starttime>\n\n"
    xml += static(day, static_day)
    if overlay:
        xml += fade(day, night)
    xml += static(night, static_night)
    if overlay:
        xml += fade(night, day)
    xml += "</background>\n"
    with open(path, "w", encoding="utf-8") as stream:
        stream.write(xml)


if __name__ == "__main__":
    main()
