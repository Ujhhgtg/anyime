"""Exercise the built addon through Fcitx5's public D-Bus frontend."""

import json
import os
from pathlib import Path
import time
import tomllib

import dbus
from dbus.mainloop.glib import DBusGMainLoop
from gi.repository import GLib


DBusGMainLoop(set_as_default=True)
bus = dbus.SessionBus()
service = "org.fcitx.Fcitx5"
portal = dbus.Interface(
    bus.get_object(service, "/org/freedesktop/portal/inputmethod"),
    "org.fcitx.Fcitx.InputMethod1",
)
context_path, _ = portal.CreateInputContext([("program", "anyime-test")])
context = dbus.Interface(
    bus.get_object(service, context_path), "org.fcitx.Fcitx.InputContext1"
)
controller = dbus.Interface(
    bus.get_object(service, "/controller"), "org.fcitx.Fcitx.Controller1"
)
commits = []
updates = []
context.connect_to_signal("CommitString", lambda text: commits.append(str(text)))
context.connect_to_signal("UpdateClientSideUI", lambda *args: updates.append(args))
context.SetCapability((1 << 39) | (1 << 4) | (1 << 1))
context.FocusIn()
controller.SetCurrentIM("anyime")
assert controller.CurrentInputMethod() == "anyime"


def wait_for(condition):
    loop = GLib.MainContext.default()
    deadline = time.monotonic() + 4
    while time.monotonic() < deadline:
        while loop.pending():
            loop.iteration(False)
        if condition():
            return
        time.sleep(0.01)
    raise AssertionError((commits, updates[-3:]))


def key(symbol, modifiers=0, release=False):
    return context.ProcessKeyEvent(symbol, 0, modifiers, release, 0)


def type_pinyin(pinyin, expected, wait_for_candidates=True):
    previous_commits = len(commits)
    for char in pinyin:
        assert key(ord(char)), char
    if wait_for_candidates:
        wait_for(lambda: updates and updates[-1][4] and updates[-1][4][0][1] == expected)
    assert key(32)
    wait_for(lambda: len(commits) > previous_commits and commits[-1] == expected)


wait_for(lambda: Path(os.environ["XDG_RUNTIME_DIR"], "anyime/daemon.sock").is_socket())
type_pinyin("nihao", "你好", wait_for_candidates=False)
type_pinyin("nh", "你好")
type_pinyin("jintiantianqizhenhao", "今天天气真好")
assert key(ord("."))
wait_for(lambda: commits[-1] == "。")
# Toggle Chinese / English punctuation (Ctrl+.)
assert key(ord("."), 4)
assert not key(ord("."))
assert key(ord("."), 4)
assert key(ord("."))
wait_for(lambda: commits[-1] == "。")
# Verify typing subsequent characters does not flash an empty candidate list.
assert key(ord("n"))
wait_for(lambda: updates and len(updates[-1][4]) > 0)
before_typing = len(updates)
for char in "ihao":
    assert key(ord(char)), char
    wait_for(lambda: len(updates) > before_typing and len(updates[-1][4]) > 0)
    assert all(len(u[4]) > 0 for u in updates[before_typing:]), updates[before_typing:]
    before_typing = len(updates)
wait_for(lambda: updates and updates[-1][4] and updates[-1][4][0][1] == "你好")
first_page_head = str(updates[-1][4][0][1])
assert key(0xFF56)  # Page_Down
wait_for(lambda: updates and updates[-1][4] and str(updates[-1][4][0][1]) != first_page_head)
assert key(ord("-"))  # PrevPage via minus
wait_for(lambda: updates and updates[-1][4] and str(updates[-1][4][0][1]) == first_page_head)
assert key(ord("="))  # NextPage via equal
wait_for(lambda: updates and updates[-1][4] and str(updates[-1][4][0][1]) != first_page_head)
assert key(0xFF1B)  # Escape
assert key(ord("F"), 5)
type_pinyin("shurufa", "輸入法")
assert key(ord("F"), 5)
type_pinyin("shurufa", "输入法")
assert key(32, 1)
assert key(ord("7"))
wait_for(lambda: commits[-1] == "７")

key(0xFFE1)
key(0xFFE1, 1, True)
assert not key(ord("a"))
key(0xFFE1)
key(0xFFE1, 1, True)
type_pinyin("nihao", "你好")

config_uri = "fcitx://config/addon/anyime"
initial_cfg = controller.GetConfig(config_uri)[0]
assert "ToggleWidth" in initial_cfg
assert "PrevPage" in initial_cfg and "NextPage" in initial_cfg
assert "PrevCandidate" in initial_cfg and "NextCandidate" in initial_cfg
assert initial_cfg["PageSize"] == "5"
controller.SetConfig(
    config_uri,
    dbus.Dictionary(
        {
            "ZZh": dbus.String("True", variant_level=1),
            "PageSize": dbus.String("8", variant_level=1),
            "NextPage": dbus.Dictionary({"0": dbus.String("bracketright", variant_level=1)}, signature="sv", variant_level=1),
        },
        signature="sv",
        variant_level=1,
    ),
)
config_path = Path(os.environ["XDG_CONFIG_HOME"], "anyime/config.toml")
wait_for(
    lambda: config_path.exists()
    and "z_zh" in tomllib.loads(config_path.read_text())["fuzzy"]
    and tomllib.loads(config_path.read_text()).get("page_size") == 8
    and tomllib.loads(config_path.read_text()).get("next_page") == ["bracketright"]
)
assert controller.GetConfig(config_uri)[0]["ZZh"] == "True"
assert controller.GetConfig(config_uri)[0]["PageSize"] == "8"
for char in "nihao":
    assert key(ord(char)), char
wait_for(lambda: updates and len(updates[-1][4]) == 8)
page1_head = str(updates[-1][4][0][1])
assert key(ord("]"))  # Customized NextPage key
wait_for(lambda: updates and updates[-1][4] and str(updates[-1][4][0][1]) != page1_head)
assert key(0xFF1B)  # Escape
type_pinyin("zongguo", "中国")

if os.environ.get("ANYIME_TEST_LIVE_CLOUD") == "1":
    controller.SetConfig(
        config_uri,
        dbus.Dictionary({"CloudInput": dbus.String("True", variant_level=1)}, signature="sv", variant_level=1),
    )
    wait_for(lambda: tomllib.loads(config_path.read_text()).get("cloud_input"))
    for char in "daofantiangang":
        assert key(ord(char)), char
    wait_for(lambda: updates and any("倒反天罡" in str(row[1]) for row in updates[-1][4]))
    position = next(i for i, row in enumerate(updates[-1][4]) if "倒反天罡" in str(row[1]))
    assert key(ord(str(position + 1)))
    wait_for(lambda: commits[-1] == "倒反天罡")
    # Also verify abbreviated jianpin cloud candidate ("dftg" -> "倒反天罡")
    for char in "dftg":
        assert key(ord(char)), char
    wait_for(lambda: updates and any("倒反天罡" in str(row[1]) for row in updates[-1][4]))
    assert key(0xFF1B)  # Escape
    print("Live WeType cloud candidate pushed and committed through Fcitx5")

history_path = Path(os.environ["XDG_STATE_HOME"], "anyime/history.json")
wait_for(lambda: json.loads(history_path.read_text())["nihao"]["你好"] == 2)
context.DestroyIC()
print("Fcitx5 commits, quick selection, daemon autostart, shortcuts, GUI config and history passed")
