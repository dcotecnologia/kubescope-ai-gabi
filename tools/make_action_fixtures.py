"""Write golden.json for the actions: what the Python catalog does with a set
of answers, which the Rust one must do alike.

Run from the root of kubescope-gabi:
    .venv/bin/python -I tools/make_action_fixtures.py
"""

import importlib
import json
import sys
from pathlib import Path

root = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(root / "src"))
sys.path.insert(0, str(root.parent / "kubescope-sdk" / "src"))

actions = importlib.import_module("kubescope.gabi.actions")
knowledge = importlib.import_module("kubescope.gabi.knowledge")


def block(document: object) -> str:
    return f"```kubescope-action\n{json.dumps(document)}\n```\n"


BLOCKS = [
    {"action": "refresh"},
    {"action": "open_view", "view": "pods"},
    {"action": "open_view", "view": "nodes"},
    {"action": "open_view", "view": "nodegroups"},
    {"action": "set_namespace", "namespace": ""},
    {"action": "search", "text": "", "regex": True},
    {"action": "search", "text": "x", "regex": "yes"},
    {"action": "show_details", "kind": "Deployment", "namespace": "a", "name": "b"},
    {"action": "show_details", "kind": "Node", "namespace": "", "name": "b"},
    {"action": "show_details", "kind": "Pod", "namespace": "a", "name": " "},
    {"action": "get_logs", "namespace": "a", "pod": "p", "since_minutes": 5},
    {"action": "get_logs", "namespace": "a", "pod": "p", "since_minutes": 0},
    {"action": "get_logs", "namespace": "a", "pod": "p", "since_minutes": True},
    {"action": "get_logs", "namespace": "a", "pod": "p", "since_minutes": 1.5},
    {"action": "get_logs", "namespace": "a", "pod": "p", "until_minutes": 3},
    {
        "action": "get_logs",
        "namespace": "a",
        "pod": "p",
        "since_minutes": 5,
        "since": "2026-10-08T13:49:00-03:00",
    },
    {
        "action": "get_logs",
        "namespace": "a",
        "pod": "p",
        "since": "2026-10-08T13:49:00-03:00",
        "until": "2026-10-08T14:49:00Z",
    },
    {
        "action": "get_logs",
        "namespace": "a",
        "pod": "p",
        "since": "2026-10-08T13:49:00-03:00",
        "until": "2026-10-08T13:00:00-03:00",
    },
    {"action": "get_logs", "namespace": "a", "pod": "p", "since": "yesterday"},
    {
        "action": "get_logs",
        "namespace": "a",
        "pod": "p",
        "since": "2026-10-08T13:49:00",
    },
    {"action": "get_logs", "namespace": "a", "pod": "p", "search": "err|warn"},
    {"action": "scale", "namespace": "a", "name": "b", "replicas": 3},
    {"action": "scale", "namespace": "a", "name": "b", "replicas": 10001},
    {"action": "scale", "namespace": "a", "name": "b"},
    {
        "action": "scale",
        "namespace": "a",
        "name": "b",
        "replicas": 1,
        "extra": 1,
        "z": 2,
    },
    {"action": "delete", "kind": "Pod", "namespace": "a", "name": "b"},
    {
        "action": "replace",
        "kind": "ConfigMap",
        "namespace": "a",
        "name": "b",
        "document": {"data": {"k": "é"}},
    },
    {
        "action": "replace",
        "kind": "ConfigMap",
        "namespace": "a",
        "name": "b",
        "document": "x",
    },
    {"action": "launch_missiles"},
    {"action": 5},
    {"nothing": 1},
    [1, 2],
]
TEXTS = [
    "no blocks at all",
    "before\n" + block({"action": "refresh"}) + "after",
    block({"action": "refresh"}) + block({"action": "open_view", "view": "pods"}),
    "```kubescope-action\nnot json\n```\n",
    '```kubescope-action   \n{"action": "refresh"}```',
    "```python\nprint(1)\n```\n" + block({"action": "refresh"}),
    "  \n" + block({"action": "refresh"}) + "  \n",
]
TIMES = [
    "2026-10-08T13:49:00-03:00",
    "2026-10-08T13:49:00+0000",
    "2026-10-08T13:49:00Z",
    "2026-10-08 13:49:00-03:00",
    "2026-10-08T13:49-03:00",
    "2026-10-08T13:49:00.5+01:00",
    "2026-10-08T13:49:00",
    "2026-10-08",
    "yesterday",
    "",
    "  2026-10-08T13:49:00-03:00  ",
]


def outcome(item: object) -> dict[str, object]:
    if isinstance(item, actions.Invalid):
        return {"invalid": item.reason}
    return {
        "action": item.action.name,
        "kind": item.action.kind,
        "args": item.args,
        "describe": actions.describe(item),
    }


golden = {
    "blocks": [
        {
            "text": block(doc),
            "result": [outcome(item) for item in actions.parse(block(doc))],
        }
        for doc in BLOCKS
    ],
    "texts": [
        {
            "text": text,
            "result": [outcome(item) for item in actions.parse(text)],
            "strip": actions.strip(text),
        }
        for text in TEXTS
    ],
    "instructions": {
        "write": actions.instructions(True),
        "read_only": actions.instructions(False),
    },
    "prompts": [
        {
            "language": language,
            "write": write,
            "languages": list(languages),
            "text": knowledge.system_prompt(language, write, languages),
        }
        for language, write, languages in (
            ("English", False, ("English",)),
            ("Português", True, ("English", "Português", "Español")),
        )
    ],
    "times": [
        {
            "text": text,
            "utc": (
                moment.strftime("%Y-%m-%dT%H:%M:%S.%f")
                if (moment := actions.parse_time(text))
                else None
            ),
        }
        for text in TIMES
    ],
}
out = root / "src/kubescope-gabi/tests/fixtures/actions/golden.json"
out.parent.mkdir(parents=True, exist_ok=True)
out.write_text(
    json.dumps(golden, indent=4, ensure_ascii=False, sort_keys=True) + "\n",
    encoding="utf-8",
)
print(out)
