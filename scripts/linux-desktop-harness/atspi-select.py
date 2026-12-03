#!/usr/bin/env python3
"""Pick an entry of a list in another app's dialog through the accessibility
tree, as a click on that row does, or print the dialog's tree.

Usage: atspi-select.py <app or window name regex> <entry name regex> [timeout seconds] [select|focus|locate]
       atspi-select.py --dump <app or window name regex>

select picks the entry through its list's selection and its own action;
focus gives it the keyboard focus (for a key press to pick it); locate prints
the entry's centre and its window's size, in window coordinates, for a
pointer click.
"""
import re
import sys
import time

import gi

gi.require_version("Atspi", "2.0")
from gi.repository import Atspi  # noqa: E402


def walk(node, depth=0):
    if node is None or depth > 40:
        return
    yield node, depth
    for index in range(node.get_child_count()):
        try:
            child = node.get_child_at_index(index)
        except Exception:
            continue
        yield from walk(child, depth + 1)


def apps(scope_re):
    desktop = Atspi.get_desktop(0)
    for index in range(desktop.get_child_count()):
        app = desktop.get_child_at_index(index)
        if app is None:
            continue
        names = [app.get_name() or ""]
        for window_index in range(app.get_child_count()):
            window = app.get_child_at_index(window_index)
            names.append((window.get_name() if window else "") or "")
        if any(scope_re.search(name) for name in names):
            yield app


def entry_name(node):
    name = node.get_name() or ""
    if name:
        return name
    # A row's text often sits in a label inside it.
    for child, _ in walk(node):
        if child is not node and child.get_role() == Atspi.Role.LABEL and child.get_name():
            return child.get_name()
    return ""


ROWS = {
    Atspi.Role.LIST_ITEM,
    Atspi.Role.TABLE_ROW,
    Atspi.Role.TABLE_CELL,
    Atspi.Role.TOGGLE_BUTTON,
    Atspi.Role.CHECK_BOX,
    Atspi.Role.RADIO_BUTTON,
}


def toplevel(node):
    while node is not None and node.get_role() not in (Atspi.Role.FRAME, Atspi.Role.DIALOG, Atspi.Role.WINDOW):
        node = node.get_parent()
    return node


def pick(scope_re, entry_re, how):
    for app in apps(scope_re):
        for node, _ in walk(app):
            try:
                if node.get_role() not in ROWS or not entry_re.search(entry_name(node)):
                    continue
                if how == "focus":
                    node.get_component_iface().grab_focus()
                elif how == "locate":
                    x, y, w, h = (lambda e: (e.x, e.y, e.width, e.height))(
                        node.get_component_iface().get_extents(Atspi.CoordType.WINDOW))
                    window = toplevel(node)
                    size = window.get_component_iface().get_extents(Atspi.CoordType.WINDOW) if window else None
                    return f"{x + w / 2:.0f} {y + h / 2:.0f} {size.width if size else 0} {size.height if size else 0}"
                else:
                    parent = node.get_parent()
                    selection = parent.get_selection_iface() if parent else None
                    if selection is not None:
                        selection.select_child(node.get_index_in_parent())
                    action = node.get_action_iface()
                    if action is not None and action.get_n_actions() > 0:
                        action.do_action(0)
                return entry_name(node)
            except Exception:
                continue
    return None


def describe(node):
    states = node.get_state_set()
    flags = [name for name, state in (
        ("selected", Atspi.StateType.SELECTED), ("sensitive", Atspi.StateType.SENSITIVE),
        ("focused", Atspi.StateType.FOCUSED), ("checked", Atspi.StateType.CHECKED),
    ) if states.contains(state)]
    action = node.get_action_iface()
    actions = [action.get_action_name(i) for i in range(action.get_n_actions())] if action else []
    selection = " selection" if node.get_selection_iface() is not None else ""
    return f"{node.get_role_name()} '{node.get_name() or ''}' {','.join(flags)} {actions}{selection}"


def main() -> int:
    if sys.argv[1] == "--dump":
        for app in apps(re.compile(sys.argv[2])):
            for node, depth in walk(app):
                try:
                    print("  " * depth + describe(node))
                except Exception:
                    pass
        return 0
    scope_re, entry_re = re.compile(sys.argv[1]), re.compile(sys.argv[2])
    deadline = time.time() + (float(sys.argv[3]) if len(sys.argv) > 3 else 10)
    how = sys.argv[4] if len(sys.argv) > 4 else "select"
    picked = pick(scope_re, entry_re, how)
    for _ in range(int(max(deadline - time.time(), 0) / 0.5)):
        if picked is not None:
            break
        time.sleep(0.5)
        picked = pick(scope_re, entry_re, how)
    if picked is None:
        print(f"no entry {sys.argv[2]} in {sys.argv[1]}")
        return 1
    print(picked if how == "locate" else f"{how}: '{picked}' in {sys.argv[1]}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
