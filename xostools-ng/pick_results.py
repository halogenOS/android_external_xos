# SPDX-FileCopyrightText: The halogenOS Project
# SPDX-License-Identifier: Apache-2.0
"""What became of each bulletin patch in a run of the picker, and the sentence that says so."""

from dataclasses import dataclass, replace
from enum import Enum, auto

from rich.markup import escape

from fetch_bulletin import BulletinPatch
from marker_commits import Marker
from onto_target import BranchSetup


class PickOutcome(Enum):
    PICKED = auto()
    WOULD_PICK = auto()
    SAME_FIX_IN_BRANCH = auto()
    MARKER_IN_BRANCH = auto()
    RECORDED_FIX_IN_BASE = auto()
    WOULD_RECORD_FIX_IN_BASE = auto()
    RECORDED_NO_CHANGE = auto()
    WOULD_RECORD_NO_CHANGE = auto()
    REVERTED_IN_BULLETIN = auto()
    VARIANT_NOT_NEEDED = auto()
    VARIANT_OF_STOPPED_FIX = auto()
    DIRECTORY_MISSING = auto()
    MERGE_IN_PROGRESS = auto()
    START_MISSING = auto()
    COMMIT_MISSING = auto()
    COMMIT_FETCH_FAILED = auto()
    SETUP_FAILED = auto()
    PICK_CONFLICT = auto()
    WOULD_CONFLICT = auto()
    WOULD_SKIP_AFTER_CONFLICT = auto()
    SKIPPED_WHILE_CHECKOUT_UNFINISHED = auto()
    GIT_FAILED = auto()

    @property
    def succeeded(self) -> bool:
        return self in _SUCCEEDED

    @property
    def adds_commit(self) -> bool:
        return self in _ADDS_COMMIT

    @property
    def shown_only_when_verbose(self) -> bool:
        return self in _SHOWN_ONLY_WHEN_VERBOSE

    @property
    def summary_label(self) -> str:
        """What the summary says of the patches that ended with this outcome, after their count."""
        return _SUMMARY_LABELS[self]


_SUMMARY_LABELS = {
    PickOutcome.PICKED: "cherry-picked",
    PickOutcome.WOULD_PICK: "would be cherry-picked",
    PickOutcome.SAME_FIX_IN_BRANCH: "already in the branch",
    PickOutcome.MARKER_IN_BRANCH: "already recorded in the branch",
    PickOutcome.RECORDED_FIX_IN_BASE: "recorded as already applied",
    PickOutcome.WOULD_RECORD_FIX_IN_BASE: "would be recorded as already applied",
    PickOutcome.RECORDED_NO_CHANGE: "recorded as changing nothing",
    PickOutcome.WOULD_RECORD_NO_CHANGE: "would be recorded as changing nothing",
    PickOutcome.REVERTED_IN_BULLETIN: "skipped, reverted by another patch of the bulletin or reverting one",
    PickOutcome.VARIANT_NOT_NEEDED: "not needed, another variant of the same fix settles them",
    PickOutcome.VARIANT_OF_STOPPED_FIX: "not handled, the same fix stopped at another variant",
    PickOutcome.DIRECTORY_MISSING: "not handled, their directory is missing",
    PickOutcome.MERGE_IN_PROGRESS: "not handled, a merge or cherry-pick is in progress",
    PickOutcome.START_MISSING: "not planned, the checkout lacks the start of the branch",
    PickOutcome.COMMIT_MISSING: "not planned, the checkout lacks their commit",
    PickOutcome.COMMIT_FETCH_FAILED: "not handled, their commit could not be fetched",
    PickOutcome.SETUP_FAILED: "not handled, the repository could not be set up",
    PickOutcome.PICK_CONFLICT: "left in conflict",
    PickOutcome.WOULD_CONFLICT: "would conflict",
    PickOutcome.WOULD_SKIP_AFTER_CONFLICT: "would be skipped after a predicted conflict",
    PickOutcome.SKIPPED_WHILE_CHECKOUT_UNFINISHED: "skipped, a conflict or staged changes remain after an earlier pick",
    PickOutcome.GIT_FAILED: "not handled, git failed",
}
assert _SUMMARY_LABELS.keys() == set(PickOutcome), "every pick outcome needs a summary label"

_SUCCEEDED = frozenset({
    PickOutcome.PICKED, PickOutcome.WOULD_PICK, PickOutcome.SAME_FIX_IN_BRANCH, PickOutcome.MARKER_IN_BRANCH,
    PickOutcome.RECORDED_FIX_IN_BASE, PickOutcome.WOULD_RECORD_FIX_IN_BASE, PickOutcome.RECORDED_NO_CHANGE,
    PickOutcome.WOULD_RECORD_NO_CHANGE, PickOutcome.REVERTED_IN_BULLETIN, PickOutcome.VARIANT_NOT_NEEDED,
})
_SHOWN_ONLY_WHEN_VERBOSE = frozenset({PickOutcome.VARIANT_OF_STOPPED_FIX, PickOutcome.SKIPPED_WHILE_CHECKOUT_UNFINISHED,
                                      PickOutcome.WOULD_SKIP_AFTER_CONFLICT})
_ADDS_COMMIT = frozenset({
    PickOutcome.PICKED, PickOutcome.WOULD_PICK, PickOutcome.RECORDED_FIX_IN_BASE,
    PickOutcome.WOULD_RECORD_FIX_IN_BASE, PickOutcome.RECORDED_NO_CHANGE, PickOutcome.WOULD_RECORD_NO_CHANGE,
})


@dataclass(frozen=True)
class PickResult:
    """The outcome for one patch in one repository, with the facts it rests on.

    `commit` is the commit that settles the outcome: the one already carrying the fix or its record, or the variant
    that was picked instead. `error_output` is the error output of the step that failed, such as git's. `predicted` is
    the outcome a dry run predicts for a fix skipped after a predicted conflict, once that conflict is resolved.
    """
    project_path: str
    patch: BulletinPatch
    outcome: PickOutcome
    commit: str | None = None
    error_output: str | None = None
    branch_setup: BranchSetup | None = None
    has_lfs: bool = False
    shallow: bool = False
    predicted: PickOutcome | None = None


def describe(result: PickResult, onto_start: str | None, branch_name: str | None) -> str:
    """The sentence the tables and the summary show for `result`, with Rich markup."""
    ref = result.patch.ref[:12]
    found = (result.commit or '')[:12]
    error = escape(result.error_output or '')
    onto = f" onto branch {escape(branch_name)}" if branch_name else ""
    match result.outcome:
        case PickOutcome.PICKED:
            return f"cherry-picked{onto}" + (" and LFS removed" if result.has_lfs else "")
        case PickOutcome.WOULD_PICK:
            return (f"would cherry-pick {ref}{onto}"
                    + (" (shallow repository, would unshallow)" if result.shallow else "")
                    + (" (has LFS, would remove it)" if result.has_lfs else ""))
        case PickOutcome.SAME_FIX_IN_BRANCH:
            return f"skipped: same fix already in branch ({found})"
        case PickOutcome.MARKER_IN_BRANCH:
            return f"skipped: record already in branch ({found})"
        case PickOutcome.RECORDED_FIX_IN_BASE:
            return f"{escape(Marker.ALREADY_APPLIED.value)} recorded (fix in base {found})"
        case PickOutcome.WOULD_RECORD_FIX_IN_BASE:
            return f"would record {escape(Marker.ALREADY_APPLIED.value)} (fix in base {found})"
        case PickOutcome.RECORDED_NO_CHANGE:
            return f"{escape(Marker.NO_CHANGE.value)} recorded: the pick changed nothing"
        case PickOutcome.WOULD_RECORD_NO_CHANGE:
            return f"would record {escape(Marker.NO_CHANGE.value)}: the pick would change nothing"
        case PickOutcome.REVERTED_IN_BULLETIN:
            return f"skipped: it and {found} of the same bulletin revert each other"
        case PickOutcome.VARIANT_NOT_NEEDED:
            return f"skipped variant: same fix as {found}"
        case PickOutcome.VARIANT_OF_STOPPED_FIX:
            return f"not handled: the same fix stopped at variant {found}"
        case PickOutcome.DIRECTORY_MISSING:
            return "directory not found"
        case PickOutcome.MERGE_IN_PROGRESS:
            return "a merge or cherry-pick is in progress in the repository; resolve or abort it first"
        case PickOutcome.START_MISSING:
            return (f"{escape(onto_start or '')} is missing in this checkout; a dry run fetches nothing, a real run "
                    "fetches it, or creates it from the manifest revision when it is a branch name no remote has")
        case PickOutcome.COMMIT_MISSING:
            return "commit missing in this checkout; a dry run fetches nothing, a real run fetches it"
        case PickOutcome.COMMIT_FETCH_FAILED:
            return f"git fetch failed: {error}"
        case PickOutcome.SETUP_FAILED:
            return f"repository not set up: {error}"
        case PickOutcome.PICK_CONFLICT:
            return f"cherry-pick failed, left in conflict for resolution: {error}"
        case PickOutcome.WOULD_CONFLICT:
            return (f"would conflict{onto}; a real run leaves it in conflict and skips the later fixes that add a "
                    "commit until it is resolved")
        case PickOutcome.WOULD_SKIP_AFTER_CONFLICT:
            once_resolved = describe(replace(result, outcome=result.predicted), onto_start, branch_name)
            return f"a real run skips it after the predicted conflict; once that is resolved: {once_resolved}"
        case PickOutcome.SKIPPED_WHILE_CHECKOUT_UNFINISHED:
            return (f"skipped: after the pick of {found}, the repository has a conflict or staged changes; resolve "
                    "them and run the picker again")
        case PickOutcome.GIT_FAILED:
            return f"git failed: {error}"
