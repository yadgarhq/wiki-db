"""`projectValidation` (wiki W3, WO18 (g); yaadgaar #1170): one required value
with no default, `orgGrants`, rendered as PROJECT_VALIDATION_ORG_GRANTS, and
refused by name unless it is "counting" or "enforcing". `mode` is removed
(ADR-1785: project validation always enforces): the closed schema refuses it
and no PROJECT_VALIDATION_MODE is rendered.

Every render starts from `chart/ci/values.yaml`, as the shared gates do, and
overrides `projectValidation` alone.

Run: python3 -m pytest scripts/tests/ -q
"""

from __future__ import annotations

import shutil
import subprocess
from pathlib import Path

import pytest
import yaml

REPO = Path(__file__).resolve().parents[2]
CHART = REPO / "chart"
CI_VALUES = CHART / "ci" / "values.yaml"


def render(body: str, tmp_path: Path) -> subprocess.CompletedProcess[str]:
    helm = shutil.which("helm")
    assert helm, "helm is required (ADR-0650): these tests assert what the chart renders"
    values = tmp_path / "values.yaml"
    values.write_text(body)
    return subprocess.run(
        [helm, "template", "wiki-db", str(CHART), "-f", str(CI_VALUES), "-f", str(values)],
        capture_output=True,
        text=True,
    )


def env_of(rendered: str) -> dict[str, str]:
    for doc in yaml.safe_load_all(rendered):
        if doc and doc.get("kind") == "Deployment":
            container = doc["spec"]["template"]["spec"]["containers"][0]
            return {e["name"]: e.get("value") for e in container.get("env", [])}
    raise AssertionError("no Deployment rendered")


def test_the_ci_baseline_renders_counting_and_no_mode() -> None:
    helm = shutil.which("helm")
    assert helm
    result = subprocess.run(
        [helm, "template", "wiki-db", str(CHART), "-f", str(CI_VALUES)],
        capture_output=True,
        text=True,
    )
    assert result.returncode == 0, result.stderr
    env = env_of(result.stdout)
    assert env["PROJECT_VALIDATION_ORG_GRANTS"] == "counting"
    assert "PROJECT_VALIDATION_MODE" not in env


@pytest.mark.parametrize("grants", ["enforcing", "counting"])
def test_each_stated_value_renders_verbatim(grants: str, tmp_path: Path) -> None:
    result = render(f'projectValidation:\n  orgGrants: "{grants}"\n', tmp_path)
    assert result.returncode == 0, result.stderr
    env = env_of(result.stdout)
    assert env["PROJECT_VALIDATION_ORG_GRANTS"] == grants
    assert "PROJECT_VALIDATION_MODE" not in env


@pytest.mark.parametrize(
    "body",
    [
        'projectValidation:\n  orgGrants: "enforcing"\n  mode: "enforcing"\n',
        'projectValidation:\n  orgGrants: "counting"\n  mode: "counting"\n',
    ],
)
def test_a_stated_mode_is_refused_by_the_closed_schema(body: str, tmp_path: Path) -> None:
    result = render(body, tmp_path)
    assert result.returncode != 0, result.stdout
    assert "mode" in result.stderr, result.stderr
    assert "additional propert" in result.stderr.lower(), result.stderr


@pytest.mark.parametrize(
    "body",
    [
        'projectValidation:\n  orgGrants: "Enforcing"\n',
        'projectValidation:\n  orgGrants: "on"\n',
        "projectValidation:\n  orgGrants: true\n",
        'projectValidation:\n  orgGrants: ""\n',
    ],
)
def test_any_other_value_is_refused_naming_the_key(body: str, tmp_path: Path) -> None:
    result = render(body, tmp_path)
    assert result.returncode != 0, result.stdout
    assert "projectValidation.orgGrants" in result.stderr, result.stderr


def test_an_absent_block_is_refused_naming_it(tmp_path: Path) -> None:
    result = render("projectValidation: null\n", tmp_path)
    assert result.returncode != 0, result.stdout
    assert "projectValidation" in result.stderr, result.stderr
