#!/usr/bin/env python3
"""Static checks for .github/workflows/cache-prune.yml: its source guard, triggers and action pin.

Nothing runs and nothing is fetched: the workflow file is parsed, and its job `if` is evaluated for
synthetic `workflow_run` events. The job cannot check itself before it starts, so this runs as a
pre-merge check in packaging-lint (via nightly-tests.py).
"""
import re
import unittest
from pathlib import Path

import yaml

ROOT = Path(__file__).resolve().parents[1]
WORKFLOW = ROOT / ".github/workflows/cache-prune.yml"
REPOSITORY = "storytold/wordcraft"
PRUNE_ACTION = "storytold/craft-common-actions/actions/cache-prune"
# The reviewed craft-common-actions revision (merge of PR #407); moving it is a reviewed change.
REVIEWED_PRUNE_SHA = "b2726eb1defb6eccdfad920cc6988e1e3ec1c3c9"
GUARD = (
    "github.event.workflow_run.event == 'push' && github.event.workflow_run.head_branch == 'main'"
    " && github.event.workflow_run.head_repository.full_name == github.repository"
)

def run(event, branch, repository):
    """A `workflow_run` payload with only the fields the guard reads."""
    head = None if repository is None else {"full_name": repository}
    return {"event": event, "head_branch": branch, "head_repository": head}


ACCEPTED = [
    run("push", "main", REPOSITORY),
]
REJECTED = [
    # A fork's pull request from a branch named main (the trigger's `branches` filter matches it).
    run("pull_request", "main", "someone/wordcraft"),
    # The same repository's pull request from a branch named main.
    run("pull_request", "main", REPOSITORY),
    run("schedule", "main", REPOSITORY),
    run("workflow_dispatch", "main", REPOSITORY),
    run("push", "feature", REPOSITORY),
    run("push", "main", "someone/wordcraft"),
    run("push", "main", None),
]


TOKEN = re.compile(r"\s*(?:('(?:[^']|'')*')|(==|&&|\(|\))|([A-Za-z_][A-Za-z0-9_.-]*))")


def tokenize(text):
    text = text.strip()
    tokens, position = [], 0
    while position < len(text):
        match = TOKEN.match(text, position)
        if match is None:
            raise ValueError(f"unsupported expression syntax at {text[position:]!r}")
        tokens.append(match.group(1) or match.group(2) or match.group(3))
        position = match.end()
    return tokens


def evaluate(expression, context):
    """Evaluate the `==`, `&&` and parenthesis subset the guard uses; anything else raises."""
    tokens = tokenize(expression[3:-2] if expression.startswith("${{") else expression)

    def operand(index):
        if index >= len(tokens) or tokens[index] in ("==", "&&", ")", "("):
            raise ValueError("malformed expression")
        token = tokens[index]
        if token.startswith("'"):
            return token[1:-1].replace("''", "'"), index + 1
        node = context
        for part in token.split("."):
            node = node.get(part) if isinstance(node, dict) else None
        return node, index + 1

    def comparison(index):
        left, index = operand(index)
        if index < len(tokens) and tokens[index] == "==":
            right, index = operand(index + 1)
            return left == right, index
        return left, index

    def conjunction(index):
        value, index = group(index)
        while index < len(tokens) and tokens[index] == "&&":
            right, index = group(index + 1)
            value = bool(value) and bool(right)
        return value, index

    def group(index):
        if index < len(tokens) and tokens[index] == "(":
            value, index = conjunction(index + 1)
            if index >= len(tokens) or tokens[index] != ")":
                raise ValueError("unbalanced parentheses")
            return value, index + 1
        return comparison(index)

    value, index = conjunction(0)
    if index != len(tokens):
        raise ValueError("unsupported trailing expression")
    return bool(value)


def event_context(event):
    return {"github": {
        "event": {"workflow_run": event},
        "repository": REPOSITORY,
    }}


class CachePruneWorkflow(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.document = yaml.safe_load(WORKFLOW.read_text(encoding="utf-8"))
        cls.job = cls.document["jobs"]["cache-prune"]
        cls.prune = next(step for step in cls.job["steps"] if step.get("name") == "Prune replaced cache entries")

    def test_guard_is_the_reviewed_same_repository_main_push_allowlist(self):
        self.assertEqual(self.job["if"], GUARD)

    def test_guard_accepts_only_same_repository_main_pushes(self):
        for event in ACCEPTED:
            with self.subTest(event=event):
                self.assertTrue(evaluate(self.job["if"], event_context(event)))
        for event in REJECTED:
            with self.subTest(event=event):
                self.assertFalse(evaluate(self.job["if"], event_context(event)))

    def test_triggers_run_after_completed_main_ci_only(self):
        # PyYAML reads the bare `on:` key as the boolean True.
        triggers = self.document.get("on", self.document.get(True))
        self.assertEqual(set(triggers), {"workflow_run"})
        self.assertEqual(triggers["workflow_run"], {"workflows": ["CI", "Printing"], "types": ["completed"], "branches": ["main"]})

    def test_prune_step_is_pinned_to_the_reviewed_full_commit(self):
        match = re.fullmatch(re.escape(PRUNE_ACTION) + r"@([0-9a-f]{40})", self.prune["uses"])
        self.assertIsNotNone(match, "the prune step must pin a full 40-character commit SHA")
        self.assertEqual(match[1], REVIEWED_PRUNE_SHA)

    def test_every_remote_action_in_the_job_is_pinned_to_a_full_commit(self):
        for step in self.job["steps"]:
            if "uses" in step:
                with self.subTest(step=step.get("name")):
                    self.assertRegex(step["uses"], r"@[0-9a-f]{40}$")


class GuardEvaluator(unittest.TestCase):
    def test_unsupported_syntax_fails_closed(self):
        for expression in ("github.event.action != 'closed'", "a || b", "contains(x, 'y')"):
            with self.subTest(expression=expression), self.assertRaises(ValueError):
                evaluate(expression, event_context(ACCEPTED[0]))


if __name__ == "__main__":
    unittest.main(verbosity=2)
