#!/usr/bin/env python3
"""Print the job summary of one `--session-restore` run from its manifest.json.

The shutdown order has its own section, with the evidence it rests on: when
neither the journal nor the store shows the order, that is not a lost layout."""
import json
from pathlib import Path
import sys

ORDERING_CHECK = 'shutdown ordering measured'


def cell(value):
    return ' '.join(str(value).split()).replace('|', '\\|').replace('`', "'").replace('<', '&lt;')[:300]


def render(manifest):
    image, restore = manifest.get('image') or {}, manifest.get('session_restore') or {}
    packages = (manifest.get('guest') or {}).get('packages') or []
    package = next((line for line in packages if 'tuna-desktop' in line), 'not read')
    lines = ['## Installed session restore', '', '| | |', '|---|---|',
             f"| Image | {cell(image.get('ref', 'unknown'))} |",
             f"| Booted digest | {cell(image.get('booted_manifest_digest') or 'not read')} |",
             f"| Package | {cell(package)} |",
             f"| Backend | {cell((manifest.get('vm') or {}).get('backend'))} |", '']
    if manifest.get('error'):
        lines += [f"**The run stopped:** {cell(manifest['error'])}", '']
    lines += ['### Restore steps', '', '| Step | Result | Failed checks |', '|---|---|---|']
    ordering = None
    for step in manifest.get('steps') or []:
        checks = step.get('checks') or []
        ordering = next((c for c in checks if c['name'] == ORDERING_CHECK), ordering)
        failed = [c['name'] for c in checks if not c['ok']]
        layout = [name for name in failed if name != ORDERING_CHECK]
        result = step['result']
        if failed and not layout:
            result = 'pass, except the shutdown order below'
        lines.append(f"| {cell(step['id'])} | {cell(result)} | {cell('; '.join(layout))} |")
    if not manifest.get('steps'):
        lines.append('| none reached | | |')
    memory = restore.get('window_memory') or {}
    logins = [key for key in ('after_logout', 'after_reboot') if key in memory]
    if logins:
        lines += ['', '### App with no session support (`restore-windows`)', '',
                  '| Login | Processes | Windows |', '|---|---|---|']
        lines += [f"| {key} | {cell(memory[key]['processes'])} | {len(memory[key]['windows'])} |" for key in logins]
    order = restore.get('shutdown_ordering') or {}
    lines += ['', '### Shutdown order at reboot', '']
    if ordering is None:
        lines.append('Not reached.')
    else:
        lines += [f"- Result: {'pass' if ordering['ok'] else 'fail'}", f"- Order: {cell(order.get('order'))}",
                  f"- Basis: {cell(order.get('basis') or 'none')}",
                  f"- Windows recorded at exit: {cell(order.get('recorded_at_exit'))}",
                  f"- Windows left unrecorded: {cell(order.get('left_unrecorded'))}"]
        if order.get('basis') == 'store':
            lines.append('- The journal does not show who went first, as on an image from before the compositor '
                         'logged its exit. The stores before and after the reboot show that the compositor recorded '
                         'the open windows.')
        if order.get('order') == 'unknown':
            lines.append('- `unknown` means neither the journal nor the stores around the reboot show who went '
                         'first. It does not mean the layout was lost: see the restore steps.')
    cleanup = manifest.get('cleanup') or {}
    lines += ['', f"Cleanup: {'complete' if cleanup.get('deleted') else 'INCOMPLETE'}"]
    return '\n'.join(lines) + '\n'


if __name__ == '__main__':
    path = Path(sys.argv[1])
    if path.is_file():
        sys.stdout.write(render(json.loads(path.read_text())))
    else:
        print('## Installed session restore\n\nThe journey wrote no manifest: see the job log.')
