"""Write golden.json: what the Python assistants (Claude Code and Codex) answer
for a set of inputs, which the Rust ones must answer alike.

Run from the root of kubescope-gabi:
    .venv/bin/python -I tools/make_assistant_fixtures.py
"""

import importlib
import json
import sys
import tempfile
from pathlib import Path

root = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(root / "src"))
sys.path.insert(0, str(root.parent / "kubescope-sdk" / "src"))

claude = importlib.import_module("kubescope.gabi.claude")
codex = importlib.import_module("kubescope.gabi.codex")
usage = importlib.import_module("kubescope.gabi.usage")
attachments = importlib.import_module("kubescope.gabi.attachments")

IMAGES = [
    attachments.Attachment("a.png", "image", b"\x01\x02\x03", "image/png"),
    attachments.Attachment("b.jpg", "image", b"hello world", "image/jpeg"),
]
CLAUDE_LINES = [
    json.dumps(
        {
            "type": "stream_event",
            "event": {"delta": {"type": "text_delta", "text": "hi é"}},
        }
    ),
    json.dumps({"type": "result", "is_error": True, "result": "boom"}),
    json.dumps({"type": "result", "is_error": True}),
    json.dumps(
        {
            "type": "result",
            "is_error": False,
            "result": "ok",
            "total_cost_usd": 0.0123,
            "usage": {
                "input_tokens": 10,
                "output_tokens": 20,
                "cache_read_input_tokens": 30,
                "cache_creation_input_tokens": 40,
                "cache_creation": {
                    "ephemeral_1h_input_tokens": 5,
                    "ephemeral_5m_input_tokens": 6,
                },
            },
        }
    ),
    json.dumps(
        {
            "type": "result",
            "usage": {
                "input_tokens": 1,
                "cache_creation": {"ephemeral_5m_input_tokens": 2},
            },
        }
    ),
    json.dumps(
        {
            "type": "result",
            "usage": {
                "input_tokens": -1,
                "output_tokens": True,
                "cache_read_input_tokens": 2.5,
            },
            "total_cost_usd": 3,
        }
    ),
    json.dumps({"type": "result", "total_cost_usd": "free"}),
    json.dumps({"type": "system"}),
    json.dumps({"event": {"delta": {"text": 3}}}),
    json.dumps([1]),
    "not json",
    "",
]
CODEX_LINES = [
    json.dumps(
        {
            "type": "item.completed",
            "item": {"type": "agent_message", "text": "Answer é"},
        }
    ),
    json.dumps(
        {"type": "item.completed", "item": {"type": "agent_message", "text": ""}}
    ),
    json.dumps({"type": "item.completed", "item": {"type": "reasoning", "text": "x"}}),
    json.dumps({"type": "turn.failed", "error": {"message": "nope"}}),
    json.dumps({"type": "turn.failed"}),
    json.dumps(
        {
            "type": "turn.completed",
            "usage": {
                "input_tokens": 100,
                "cached_input_tokens": 30,
                "output_tokens": 7,
            },
        }
    ),
    json.dumps(
        {
            "type": "turn.completed",
            "usage": {"input_tokens": 10, "cached_input_tokens": 30},
        }
    ),
    json.dumps({"type": "turn.completed"}),
    "garbage",
]


def usage_of(value):
    if value is None:
        return None
    return [
        value.input_tokens,
        value.output_tokens,
        value.cache_read,
        value.cache_write,
        value.cost,
        value.cache_ttl,
    ]


total = usage.Usage(1, 2, 3, 4, 0.5, 300) + usage.Usage(10, 20, 30, 40, None, 3600)
golden = {
    "claude": {
        "options": [claude.options(model, "S é") for model in (None, "opus")],
        "image_options": claude.image_options("opus", "S"),
        "image_payload": claude.image_payload("why é?", IMAGES),
        "lines": [
            {
                "line": line,
                "parsed": list(claude.parse_line(line)),
                "usage": usage_of(claude.parse_usage(line)),
                "result": claude._is_result(line),
            }
            for line in CLAUDE_LINES
        ],
        "guide": [claude.guide(code) for code in ("pt", "pt-BR", "en", "")],
    },
    "codex": {
        "options": [codex.options(model, "S") for model in (None, "gpt-5")],
        "compose": codex.compose("be kind", "q é"),
        "image_files": codex.image_files(["/a.png", "/b.png"]),
        "lines": [
            {
                "line": line,
                "parsed": list(codex.parse_line(line)),
                "usage": usage_of(codex.parse_usage(line)),
            }
            for line in CODEX_LINES
        ],
        "guide": codex.GUIDE,
        "temp": tempfile.gettempdir(),
    },
    "usage": {
        "sum": usage_of(total),
        "sum_context": total.context,
        "cache_hit": usage.Usage(0, 0, 3, 1).cache_hit,
        "empty_cache_hit": usage.Usage().cache_hit,
        "truthy": [bool(usage.Usage()), bool(usage.Usage(0, 1)), bool(usage.Usage(1))],
        "compact": [
            usage.compact(n)
            for n in (0, 999, 1000, 12345, 999_999, 1_000_000, 2_500_000)
        ],
    },
}
out = root / "src/kubescope-gabi/tests/fixtures/assistants/golden.json"
out.write_text(
    json.dumps(golden, indent=4, ensure_ascii=False, sort_keys=True) + "\n",
    encoding="utf-8",
)
print(out)
