# Modified to pass the checked workspace to learning commands.

from __future__ import annotations

import argparse
from typing import TYPE_CHECKING

from pyfpa.cli_helpers import Register, _failure, _in_workspace, _success

if TYPE_CHECKING:
    from pyfpa.memory.workspace import Workspace


@_in_workspace("correction-record", "recording corrections")
def command_correction_record(args: argparse.Namespace, opened: Workspace) -> int:
    from pyfpa.memory.corrections import Correction, Override, save_correction

    root = opened.root
    workspace = opened.memory
    try:
        override = None
        if args.override_value is not None and args.override_path is None:
            raise ValueError("override_value requires override_path")
        if args.override_path is not None:
            override = Override.model_validate({"path": args.override_path, "value": args.override_value})
        correction = Correction(
            slug=args.slug,
            type=args.type,
            target=args.target,
            status=args.status,
            date=args.date,
            override=override,
            notes=args.notes or "",
        )
        save_correction(correction, workspace / "corrections")
    except Exception as exc:
        return _failure("correction-record", root, "invalid_correction", str(exc))
    return _success(
        "correction-record",
        root,
        {
            "slug": correction.slug,
            "type": correction.type,
            "target": correction.target,
            "status": correction.status,
            "date": correction.date,
            "override": correction.override.model_dump() if correction.override else None,
            "corrections_dir": str(workspace / "corrections"),
        },
    )


@_in_workspace("correction-list", "listing corrections")
def command_correction_list(args: argparse.Namespace, opened: Workspace) -> int:
    from pyfpa.memory.corrections import load_corrections

    root = opened.root
    workspace = opened.memory
    try:
        corrections = load_corrections(workspace / "corrections")
    except Exception as exc:
        return _failure("correction-list", root, "invalid_correction", str(exc))
    filtered = [
        c for c in corrections
        if args.status is None or c.status == args.status
    ]
    return _success(
        "correction-list",
        root,
        {
            "corrections": [
                {"slug": c.slug, "type": c.type, "target": c.target, "status": c.status}
                for c in filtered
            ],
            "correction_count": len(filtered),
            "writes_performed": False,
        },
    )


@_in_workspace("scorecard-render", "rendering scorecard")
def command_scorecard_render(args: argparse.Namespace, opened: Workspace) -> int:
    from pyfpa.backtest.learn import render_scorecard
    from pyfpa.backtest.snapshot import load_forecast_snapshots

    root = opened.root
    workspace = opened.memory
    snapshots, parse_errors = load_forecast_snapshots(workspace)
    if parse_errors:
        return _failure(
            "scorecard-render",
            root,
            "invalid_snapshot",
            "; ".join(parse_errors),
        )
    scored = [s for s in snapshots if s.score is not None]
    unscored = [s for s in snapshots if s.score is None]
    scorecard_path = workspace / "scorecard.md"
    try:
        scorecard_path.write_text(render_scorecard(snapshots), encoding="utf-8")
    except Exception as exc:
        return _failure("scorecard-render", root, "render_failed", str(exc))
    return _success(
        "scorecard-render",
        root,
        {
            "scorecard_path": str(scorecard_path),
            "snapshot_count": len(snapshots),
            "scored_count": len(scored),
            "unscored_count": len(unscored),
        },
    )


@_in_workspace("experiment-list", "listing experiments")
def command_experiment_list(args: argparse.Namespace, opened: Workspace) -> int:
    from pyfpa.memory.experiments import load_experiments

    root = opened.root
    workspace = opened.memory
    try:
        experiments = load_experiments(workspace / "experiments")
    except Exception as exc:
        return _failure("experiment-list", root, "invalid_experiment", str(exc))
    filtered = [
        e for e in experiments
        if args.status is None or e.status == args.status
    ]
    return _success(
        "experiment-list",
        root,
        {
            "experiments": [
                {
                    "slug": e.slug,
                    "status": e.status,
                    "hypothesis": e.hypothesis,
                    "snapshot": e.snapshot,
                    "created": e.created,
                }
                for e in filtered
            ],
            "experiment_count": len(filtered),
            "writes_performed": False,
        },
    )


@_in_workspace("context-pack", "building a context pack")
def command_context_pack(args: argparse.Namespace, opened: Workspace) -> int:
    from pyfpa.memory.retrieval import (
        build_memory_index,
        render_context_pack,
        search_memory,
    )

    root = opened.root
    workspace = opened.memory
    try:
        index = build_memory_index(workspace)
        hits = search_memory(index, args.task, categories=args.category or None, limit=args.limit)
        pack = render_context_pack(args.task, hits)
    except Exception as exc:
        return _failure("context-pack", root, "context_pack_failed", str(exc))
    return _success(
        "context-pack",
        root,
        {
            "pack": pack,
            "hit_count": len(hits),
            "entry_count": len(index.entries),
            "writes_performed": False,
        },
    )


@_in_workspace("onboarding-render", "rendering onboarding outputs")
def command_onboarding_render(args: argparse.Namespace, opened: Workspace) -> int:
    from pyfpa.memory.intake import load_intake
    from pyfpa.memory.onboarding import ArchitectureProposal, write_onboarding_outputs

    root = opened.root
    workspace = opened.memory
    try:
        intake = load_intake(workspace / "intake.md")
        proposal = ArchitectureProposal(
            summary=args.proposal_summary,
            connectors=args.connector or [],
            model_components=args.model_component or [],
            generated_skills=args.generated_skill or [],
            risks=args.risk or [],
            validation_checks=args.validation_check or [],
        )
        profile_path, proposal_path = write_onboarding_outputs(intake, workspace, proposal, overwrite=args.overwrite)
    except Exception as exc:
        return _failure("onboarding-render", root, "onboarding_render_failed", str(exc))
    return _success(
        "onboarding-render",
        root,
        {
            "profile_path": str(profile_path),
            "proposal_path": str(proposal_path),
        },
    )


def register(add: Register) -> None:
    cmd = add(
        "correction-record", command_correction_record,
        "Record one typed human correction into .fpa/corrections/",
    )
    cmd.add_argument("--slug", required=True)
    cmd.add_argument("--type", required=True, choices=("parametric", "structural", "context"))
    cmd.add_argument("--target", required=True)
    cmd.add_argument("--status", choices=("open", "applied", "superseded"), default="open")
    cmd.add_argument("--date", required=True)
    cmd.add_argument("--notes", default="")
    cmd.add_argument("--override-path")
    cmd.add_argument("--override-value", type=float)

    cmd = add("correction-list", command_correction_list, "List recorded corrections")
    cmd.add_argument("--status", choices=("open", "applied", "superseded"))

    add(
        "scorecard-render", command_scorecard_render,
        "Load all snapshots, render the scorecard, write .fpa/scorecard.md",
    )

    cmd = add("experiment-list", command_experiment_list, "List experiment records from .fpa/experiments/")
    cmd.add_argument("--status", choices=("draft", "proposed", "accepted", "rejected", "reverted"))

    cmd = add(
        "context-pack", command_context_pack,
        "Build a bounded task-relevant memory pack from .fpa/ for an agent",
    )
    cmd.add_argument("--task", required=True)
    cmd.add_argument("--category", action="append", default=[])
    cmd.add_argument("--limit", type=int, default=8)

    cmd = add(
        "onboarding-render", command_onboarding_render,
        "Write business-profile.md and initial-model-architecture.md from intake",
    )
    cmd.add_argument("--proposal-summary", required=True)
    cmd.add_argument("--overwrite", action="store_true", help="Replace existing profile and architecture proposal")
    cmd.add_argument("--connector", action="append", default=[])
    cmd.add_argument("--model-component", action="append", default=[])
    cmd.add_argument("--generated-skill", action="append", default=[])
    cmd.add_argument("--risk", action="append", default=[])
    cmd.add_argument("--validation-check", action="append", default=[])
