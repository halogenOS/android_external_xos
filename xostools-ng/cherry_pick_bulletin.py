#!/usr/bin/env python3
"""
Cherry-pick security patches from Android Security Bulletins.

Cherry-picks security patches for a specific Android version from
Android Security Bulletins, with deferred pushing support.
"""

import sys
import signal
import argparse
import threading
import xml.etree.ElementTree as ET
from collections import Counter, defaultdict
from concurrent.futures import ThreadPoolExecutor, as_completed
from dataclasses import dataclass, replace
from pathlib import Path

import git
from rich.markup import escape
from rich.progress import Progress, SpinnerColumn, TextColumn, BarColumn, MofNCompleteColumn, TimeElapsedColumn
from rich.table import Table

from xos_common import (
    GitOperations,
    ProjectMapping,
    build_project_mappings,
    commit_exists,
    console,
    ensure_aosp_remote,
    find_matching_projects,
    find_project_in_default_manifest,
    get_android_top,
    get_xos_target_branch_for_tracked_project,
    git_error_output,
    handle_lfs_cleanup,
    temporary_manifest,
    track_project_in_xos,
    truncate_project_name,
)
from git_credential_prompts import switch_off_git_credential_prompts

from bulletin_history import FixPlan, PlannedAction, plan_fixes
from bulletin_push import BranchPusher, PushFailure, PushTarget, read_xos_remote_url
from fetch_bulletin import BulletinPatch, PatchLevel, get_bulletin_patches, patches_for_android_version
from git_lock import GitRepoLock
from marker_commits import Marker, create_marker_commit
from onto_target import BranchSetup, OntoStartMissing, OntoTarget
from patch_commits import fetch_missing_commits
from pick_results import PickOutcome, PickResult, describe
from pick_simulation import PickSimulator, SimulatedPick, simulate_picks

# Global stop event for graceful shutdown
stop_event = threading.Event()


def signal_handler(signum, frame):
    """Handle SIGINT (Ctrl+C) gracefully."""
    console.print("\n[red]Interrupted! Shutting down workers...[/red]")
    stop_event.set()
    sys.exit(1)


signal.signal(signal.SIGINT, signal_handler)


@dataclass(frozen=True)
class RepositoryPatches:
    """The bulletin patches that go into one repository of the tree."""
    mapping: ProjectMapping
    patches: tuple[BulletinPatch, ...]


@dataclass(frozen=True)
class PickTarget:
    """The commit the plan of a repository is made against, and the base its branch starts from."""
    tip: str
    base: str | None


def has_lfs_config(project_path: Path) -> bool:
    gitattributes = project_path / ".gitattributes"
    return (project_path / ".lfsconfig").exists() or (gitattributes.exists() and 'merge=lfs' in gitattributes.read_text())


def merge_in_progress(repo: git.Repo) -> bool:
    """A merge or cherry-pick in progress, or unmerged paths, read from the git directory and the index only.

    git status would scan the working tree and can rewrite the index of a checkout that a build reads.
    """
    git_dir = Path(repo.git_dir)
    return ((git_dir / "MERGE_HEAD").exists() or (git_dir / "CHERRY_PICK_HEAD").exists()
            or bool(repo.git.ls_files('--unmerged')))


def checkout_unfinished(repo: git.Repo) -> bool:
    """A merge or cherry-pick in progress, or staged changes left uncommitted, which a further pick would go onto."""
    return merge_in_progress(repo) or repo.is_dirty(index=True, working_tree=False)


def find_release_tag(repo: git.Repo, tip: str) -> str | None:
    """The latest android-* tag reachable from `tip`: the AOSP release a merge-aosp fork sits on, so that the
    commits between it and the tip are the ones the ROM added."""
    if not repo.git.tag('--list', 'android-*', '--merged', tip):
        return None
    return repo.git.describe('--tags', '--abbrev=0', '--match', 'android-*', tip)


def head_contains(repo: git.Repo, revision: str) -> bool:
    """Whether HEAD is `revision` or builds on it, so picks stacked on it by an earlier run are kept."""
    return commit_exists(repo, revision) and repo.is_ancestor(repo.commit(revision), repo.head.commit)


def check_out_revision(repo: git.Repo, mapping: ProjectMapping):
    """Check out the manifest revision of the project, unless HEAD already builds on it."""
    if head_contains(repo, mapping.revision):
        return
    try:
        repo.git.checkout(mapping.revision)
    except git.exc.GitCommandError:
        repo.git.fetch(mapping.remote)
        repo.git.checkout('-b', mapping.revision, f"{mapping.remote}/{mapping.revision}")
        repo.heads[mapping.revision].set_tracking_branch(repo.remotes[mapping.remote].refs[mapping.revision])


def unshallow(repo: git.Repo, mapping: ProjectMapping, project_path: Path):
    if GitOperations.is_shallow_repo(project_path):
        repo.git.fetch(mapping.remote, "--unshallow")


def xos_remote_default_branch():
    """Default branch of the XOS remote, read from the working manifest snippet.

    Newly tracked projects are added to manifest/snippets/XOS.xml without an
    explicit revision, so they inherit the XOS remote's revision.
    get_xos_target_branch_for_tracked_project reads the synced .repo copy, which
    lags fresh tracking; fall back to the working snippet so push-only mode can
    still resolve a branch for them.
    """
    xos_snippet = get_android_top() / "manifest/snippets/XOS.xml"
    if not xos_snippet.exists():
        return None
    remote = ET.parse(xos_snippet).getroot().find("remote[@name='XOS']")
    if remote is not None and remote.get('revision'):
        return remote.get('revision').replace('refs/heads/', '')
    return None


class RepositoryPicker:
    """Picks the bulletin patches of one repository, or in a dry run plans them without changing anything."""

    def __init__(self, picker: 'BulletinCherryPicker', patches: RepositoryPatches):
        self.picker = picker
        self.mapping = patches.mapping
        self.patches = patches.patches
        self.project_path = picker.top / self.mapping.local_path

    def result(self, patch: BulletinPatch, outcome: PickOutcome, **facts) -> PickResult:
        return PickResult(project_path=self.mapping.local_path, patch=patch, outcome=outcome, **facts)

    def fail_all(self, outcome: PickOutcome, error_output: str | None = None) -> list[PickResult]:
        return [self.result(patch, outcome, error_output=error_output) for patch in self.patches]

    def run(self) -> list[PickResult]:
        if not self.project_path.exists():
            return self.fail_all(PickOutcome.DIRECTORY_MISSING)
        try:
            if self.picker.dry_run:
                return self.plan(git.Repo(self.project_path))
            with GitRepoLock(self.project_path):
                return self.pick(git.Repo(self.project_path))
        except git.exc.GitCommandError as error:
            return self.fail_all(PickOutcome.GIT_FAILED, error_output=git_error_output(error))

    def plan(self, repo: git.Repo) -> list[PickResult]:
        """Report what a real run would do, changing nothing in the checkout. After a predicted conflict, the fixes
        that add a commit are reported as skipped, as a real run skips them, together with what they would do once
        the conflict is resolved, predicted without the conflicting fix."""
        if merge_in_progress(repo):
            return self.fail_all(PickOutcome.MERGE_IN_PROGRESS)
        onto = self.picker.onto
        if onto:
            start = onto.find_local_start(repo)
            if start is None:
                return self.fail_all(PickOutcome.START_MISSING)
            target = PickTarget(tip=onto.predict_tip(repo, self.picker.force_recreate, start), base=start)
        else:
            tip = 'HEAD' if head_contains(repo, self.mapping.revision) else self.mapping.revision
            target = PickTarget(tip=tip, base=find_release_tag(repo, tip))

        present = [patch for patch in self.patches if commit_exists(repo, patch.ref)]
        results = [self.result(patch, PickOutcome.COMMIT_MISSING)
                   for patch in self.patches if patch not in present]
        has_lfs = has_lfs_config(self.project_path)
        shallow = GitOperations.is_shallow_repo(self.project_path)
        with simulate_picks(repo, target.tip) as simulator:
            plans = iter(plan_fixes(repo, present, target.base, target.tip))
            for plan in plans:
                plan_results = self.predict_fix(repo, simulator, plan, has_lfs=has_lfs, shallow=shallow)
                if any(result.outcome is PickOutcome.WOULD_CONFLICT for result in plan_results):
                    # Takes the remaining plans from the iterator, which ends the loop.
                    for later in plans:
                        predicted = self.predict_fix(repo, simulator, later, has_lfs=has_lfs, shallow=shallow)
                        plan_results += self.skip_after_conflict(later, predicted)
                results.extend(plan_results)
        return results

    def predict_fix(self, repo: git.Repo, simulator: PickSimulator, plan: FixPlan, has_lfs: bool,
                    shallow: bool) -> list[PickResult]:
        if plan.action is PlannedAction.PICK:
            return self.simulate_fix(repo, simulator, plan, has_lfs=has_lfs, shallow=shallow)
        return self.settle_without_pick(repo, plan)

    @staticmethod
    def skip_after_conflict(plan: FixPlan, predicted: list[PickResult]) -> list[PickResult]:
        """The `predicted` results of a fix after a predicted conflict, as a real run reports them: a fix that would
        add a commit is skipped, and its results keep what it would do once the conflict is resolved."""
        if not plan.action.changes_branch:
            return predicted
        return [replace(result, outcome=PickOutcome.WOULD_SKIP_AFTER_CONFLICT, predicted=result.outcome)
                for result in predicted]

    def simulate_fix(self, repo: git.Repo, simulator: PickSimulator, plan: FixPlan, has_lfs: bool,
                     shallow: bool) -> list[PickResult]:
        """What `pick_fix` would do: the first variant that applies is used; when every variant conflicts, the first
        would be left in conflict."""
        for variant in plan.variants:
            match simulator.pick(repo.commit(variant.ref)):
                case SimulatedPick.CONFLICTS:
                    continue
                case SimulatedPick.APPLIES:
                    result = self.result(variant, PickOutcome.WOULD_PICK, has_lfs=has_lfs, shallow=shallow)
                case SimulatedPick.CHANGES_NOTHING:
                    result = self.result(variant, PickOutcome.WOULD_RECORD_NO_CHANGE)
            return self.with_other_variants(plan, result)
        return self.with_other_variants(plan, self.result(plan.variants[0], PickOutcome.WOULD_CONFLICT))

    def set_up(self, repo: git.Repo) -> tuple[PickTarget, BranchSetup | None]:
        """Check out the branch the picks go onto."""
        ensure_aosp_remote(repo, self.mapping.aosp_name)
        unshallow(repo, self.mapping, self.project_path)
        onto = self.picker.onto
        if onto:
            setup = onto.set_up_branch(repo, self.project_path, self.mapping.local_path, self.mapping.aosp_name,
                                       self.picker.force_recreate)
            base = onto.find_local_start(repo) or onto.fetch_start(repo, self.mapping.aosp_name)
            return PickTarget(tip='HEAD', base=base), setup
        check_out_revision(repo, self.mapping)
        return PickTarget(tip='HEAD', base=find_release_tag(repo, 'HEAD')), None

    def fetch_patch_commits(self, repo: git.Repo) -> dict[str, str]:
        """Fetch the patch commits the checkout lacks; the error output from git for each one that could not be
        fetched."""
        refs_by_url = defaultdict(list)
        for patch in self.patches:
            refs_by_url[patch.repo_url].append(patch.ref)
        return {failure.ref: failure.git_stderr
                for repo_url, refs in refs_by_url.items()
                for failure in fetch_missing_commits(repo, repo_url, refs)}

    def pick(self, repo: git.Repo) -> list[PickResult]:
        if merge_in_progress(repo):
            return self.fail_all(PickOutcome.MERGE_IN_PROGRESS)
        try:
            target, setup = self.set_up(repo)
        except git.exc.GitCommandError as error:
            return self.fail_all(PickOutcome.SETUP_FAILED, error_output=git_error_output(error))
        except OntoStartMissing as error:
            return self.fail_all(PickOutcome.SETUP_FAILED, error_output=str(error))

        fetch_failures = self.fetch_patch_commits(repo)
        results = [self.result(patch, PickOutcome.COMMIT_FETCH_FAILED, error_output=fetch_failures[patch.ref])
                   for patch in self.patches if patch.ref in fetch_failures]
        present = [patch for patch in self.patches if patch.ref not in fetch_failures]

        plans = iter(plan_fixes(repo, present, target.base, target.tip))
        for plan in plans:
            if stop_event.is_set():
                break
            if plan.action is PlannedAction.PICK:
                plan_results = self.pick_fix(repo, plan)
            else:
                plan_results = self.settle_without_pick(repo, plan)
            if checkout_unfinished(repo):
                # Takes the remaining plans from the iterator, which ends the loop.
                plan_results += [result for later in plans
                                 for result in self.settle_after_stop(repo, later, stopped_at=plan_results[0].patch)]
            results.extend(replace(result, branch_setup=setup) for result in plan_results)
        return results

    def settle_after_stop(self, repo: git.Repo, plan: FixPlan, stopped_at: BulletinPatch) -> list[PickResult]:
        """Results of a fix after the pick of `stopped_at` left the checkout unfinished: a fix that would add a commit
        is skipped, and a fix the branch or the base it starts from already has is settled as usual."""
        if plan.action.changes_branch:
            return [self.result(variant, PickOutcome.SKIPPED_WHILE_CHECKOUT_UNFINISHED, commit=stopped_at.ref)
                    for variant in plan.variants]
        return self.settle_without_pick(repo, plan)

    def settle_without_pick(self, repo: git.Repo, plan: FixPlan) -> list[PickResult]:
        """Results of a fix that the branch or the base it starts from already has; a real run records the fix in the
        base."""
        deciding = plan.deciding_variant
        match plan.action:
            case PlannedAction.SKIP_SAME_FIX_IN_BRANCH:
                outcome = PickOutcome.SAME_FIX_IN_BRANCH
            case PlannedAction.SKIP_MARKER_IN_BRANCH:
                outcome = PickOutcome.MARKER_IN_BRANCH
            case PlannedAction.SKIP_REVERTED_IN_BULLETIN:
                outcome = PickOutcome.REVERTED_IN_BULLETIN
            case PlannedAction.RECORD_FIX_IN_BASE if self.picker.dry_run:
                outcome = PickOutcome.WOULD_RECORD_FIX_IN_BASE
            case PlannedAction.RECORD_FIX_IN_BASE:
                try:
                    create_marker_commit(repo, Marker.ALREADY_APPLIED, repo.commit(deciding.ref),
                                         f"Original commit was already applied in {plan.found_commit}")
                except git.exc.GitCommandError as error:
                    return self.with_other_variants(
                        plan, self.result(deciding, PickOutcome.GIT_FAILED, error_output=git_error_output(error)))
                outcome = PickOutcome.RECORDED_FIX_IN_BASE
        return self.with_other_variants(plan, self.result(deciding, outcome, commit=plan.found_commit))

    def with_other_variants(self, plan: FixPlan, result: PickResult) -> list[PickResult]:
        """`result` of the variant that settles the fix or stops it, followed by a result for every other variant."""
        other = PickOutcome.VARIANT_NOT_NEEDED if result.outcome.succeeded else PickOutcome.VARIANT_OF_STOPPED_FIX
        return [result, *(self.result(variant, other, commit=result.patch.ref)
                          for variant in plan.variants if variant is not result.patch)]

    def pick_fix(self, repo: git.Repo, plan: FixPlan) -> list[PickResult]:
        """Try the variants oldest first; the first that applies is used. When every variant conflicts, the first is
        picked again and left in conflict for manual resolution."""
        for variant in plan.variants:
            result = self.pick_variant(repo, variant)
            if result.outcome is not PickOutcome.PICK_CONFLICT:
                return self.with_other_variants(plan, result)
            try:
                repo.git.cherry_pick('--abort')
            except git.exc.GitCommandError as error:
                return self.with_other_variants(
                    plan, self.result(variant, PickOutcome.GIT_FAILED, error_output=git_error_output(error)))
        return self.with_other_variants(plan, self.pick_variant(repo, plan.variants[0]))

    def pick_variant(self, repo: git.Repo, patch: BulletinPatch) -> PickResult:
        commit = repo.commit(patch.ref)
        mainline = ['-m', '1'] if len(commit.parents) > 1 else []
        try:
            repo.git.cherry_pick(patch.ref, *mainline, '--no-edit')
        except git.exc.GitCommandError as error:
            if not (Path(repo.git_dir) / "CHERRY_PICK_HEAD").exists():
                return self.result(patch, PickOutcome.GIT_FAILED, error_output=git_error_output(error))
            if repo.git.ls_files('--unmerged') or repo.is_dirty(index=True, working_tree=False):
                return self.result(patch, PickOutcome.PICK_CONFLICT, error_output=git_error_output(error))
            try:
                repo.git.cherry_pick('--abort')
                create_marker_commit(repo, Marker.NO_CHANGE, commit,
                                     "Cherry-pick resulted in no changes - commit may no longer be applicable")
            except git.exc.GitCommandError as no_change_error:
                return self.result(patch, PickOutcome.GIT_FAILED, error_output=git_error_output(no_change_error))
            return self.result(patch, PickOutcome.RECORDED_NO_CHANGE)

        has_lfs = has_lfs_config(self.project_path)
        if has_lfs:
            cleaned, message = handle_lfs_cleanup(self.project_path)
            if not cleaned:
                return self.result(patch, PickOutcome.GIT_FAILED, error_output=f"LFS cleanup failed: {message}")
        return self.result(patch, PickOutcome.PICKED, has_lfs=has_lfs)


class BulletinCherryPicker:
    def __init__(self, bulletin_dates: list[str], android_version: str, dry_run: bool, max_workers: int,
                 push_only: bool, onto: str | None, branch_name: str | None, force_recreate: bool, verbose: bool,
                 directory_filter: str | None):
        self.bulletin_dates = bulletin_dates
        self.android_version = android_version
        self.dry_run = dry_run
        self.max_workers = max_workers
        self.push_only = push_only
        self.onto_argument = onto
        self.branch_name_argument = branch_name
        self.onto: OntoTarget | None = None
        self.force_recreate = force_recreate
        self.verbose = verbose
        self.directory_filter = directory_filter
        self.top = get_android_top()

    def verbose_print(self, message):
        """Print message only if verbose mode is enabled."""
        if self.verbose:
            console.print(message)

    def fetch_bulletins(self) -> tuple[list[PatchLevel], list[BulletinPatch]]:
        """The patch levels of every bulletin asked for, and their patches for the Android version."""
        patch_levels = []
        patches = []
        for bulletin_date in self.bulletin_dates:
            console.print(f"[cyan]Fetching security bulletin for {bulletin_date}...[/cyan]")
            levels = get_bulletin_patches(bulletin_date)
            patch_levels.extend(levels)
            date_patches = patches_for_android_version(levels, self.android_version)
            patches.extend(date_patches)
            if date_patches:
                console.print(f"[green]Found {len(date_patches)} patches for Android {self.android_version} in {bulletin_date}[/green]")
            else:
                console.print(f"[yellow]No patches found for Android {self.android_version} in {bulletin_date}[/yellow]")
        return patch_levels, patches

    def group_by_repository(self, patches: list[BulletinPatch],
                            project_mappings: dict[str, ProjectMapping]) -> list[RepositoryPatches]:
        """The patches of each repository of the tree, tracking every repository a patch goes into."""
        by_path: dict[str, tuple[ProjectMapping, list[BulletinPatch]]] = {}
        unmatched = []
        for patch in patches:
            matching_projects = find_matching_projects(patch.name, project_mappings)
            if not matching_projects:
                unmatched.append(patch.name)
                continue
            for mapping in matching_projects:
                if self.directory_filter and mapping.local_path != self.directory_filter:
                    continue
                if find_project_in_default_manifest(mapping.local_path) is None:
                    console.print(f"[red]FATAL: Project {mapping.local_path} not found in default manifest[/red]")
                    console.print("[red]This indicates a serious issue. Exiting to keep tree clean.[/red]")
                    sys.exit(1)
                track_project_in_xos(mapping.local_path, dry_run=self.dry_run)
                by_path.setdefault(mapping.local_path, (mapping, []))[1].append(patch)

        if unmatched:
            unique_unmatched = list(dict.fromkeys(unmatched))
            console.print(f"[yellow]Warning: No local projects found for {len(unique_unmatched)} patches:[/yellow]")
            for repo_name in unique_unmatched:
                console.print(f"  [yellow]- {repo_name}[/yellow]")

        return [RepositoryPatches(mapping, tuple(repo_patches)) for mapping, repo_patches in by_path.values()]

    def find_push_branch(self, mapping: ProjectMapping) -> str | None:
        if self.onto:
            return self.onto.branch_name
        return get_xos_target_branch_for_tracked_project(mapping.local_path) or xos_remote_default_branch()

    def pick_all(self, repositories: list[RepositoryPatches]) -> list[PickResult]:
        """Process the repositories in parallel, the patches of each repository one after the other."""
        prefix = "[DRY RUN] " if self.dry_run else ""
        total = sum(len(repository.patches) for repository in repositories)
        self.verbose_print(f"\n[bold]{prefix}Processing {total} cherry-pick operations...[/bold]")
        results = []
        with Progress(
            SpinnerColumn(),
            TextColumn("[progress.description]{task.description}"),
            BarColumn(),
            MofNCompleteColumn(),
            TimeElapsedColumn(),
            console=console
        ) as progress, ThreadPoolExecutor(max_workers=min(self.max_workers, len(repositories))) as executor:
            pick_task = progress.add_task(f"[cyan]Cherry-picking patches {prefix.strip()}", total=total)
            futures = {executor.submit(RepositoryPicker(self, repository).run): repository
                       for repository in repositories}
            for future in as_completed(futures):
                if stop_event.is_set():
                    executor.shutdown(wait=False, cancel_futures=True)
                    break
                results.extend(future.result())
                progress.advance(pick_task, len(futures[future].patches))
        return results

    def describe(self, result: PickResult) -> str:
        return describe(result, onto_start=self.onto.spelled if self.onto else None,
                        branch_name=self.onto.branch_name if self.onto else None)

    def display_results(self, results: list[PickResult]):
        succeeded = [result for result in results if result.outcome.succeeded]
        failed = [result for result in results if not result.outcome.succeeded]
        if succeeded:
            console.print(f"\n[bold green]Successful cherry-picks ({len(succeeded)}):[/bold green]")
            table = Table(show_header=True, header_style="bold blue")
            table.add_column("Project", style="cyan", no_wrap=True)
            table.add_column("Patch", style="yellow", no_wrap=True)
            table.add_column("Message", style="green")
            table.add_column("Branch", style="magenta", no_wrap=True)
            table.add_column("", width=2)
            for result in succeeded:
                table.add_row(truncate_project_name(result.project_path), result.patch.ref[:12], self.describe(result),
                              result.branch_setup.name.lower() if result.branch_setup else "",
                              "✅" if result.outcome.adds_commit else "⏭️")
            console.print(table)
        if failed:
            console.print(f"\n[bold red]Failed cherry-picks ({len(failed)}):[/bold red]")
            table = Table(show_header=True, header_style="bold red")
            table.add_column("Project", style="cyan", no_wrap=True)
            table.add_column("Patch", style="yellow", no_wrap=True)
            table.add_column("Error", style="red")
            table.add_column("", width=2)
            for result in failed:
                table.add_row(truncate_project_name(result.project_path), result.patch.ref[:12],
                              self.describe(result), "❌")
            console.print(table)

    def print_summary(self, results: list[PickResult]):
        console.print("\n" + "=" * 60)
        console.print(f"[bold]{'Dry run' if self.dry_run else 'Security bulletin cherry-pick'} complete:[/bold] "
                      f"{len(results)} patches")
        counts = Counter(result.outcome for result in results)
        for outcome, count in sorted(counts.items(), key=lambda item: (-item[1], item[0].summary_label)):
            colour = 'green' if outcome.succeeded else 'red'
            console.print(f"  [{colour}]{count}[/{colour}] {outcome.summary_label}")
        failed = [result for result in results if not result.outcome.succeeded]
        if failed:
            console.print(f"\n[red]Not handled ({len(failed)}):[/red]")
            for result in failed:
                if not result.outcome.shown_only_when_verbose or self.verbose:
                    console.print(f"  [red]- {result.project_path} ({result.patch.ref[:12]}):[/red] {self.describe(result)}")

    def push(self, repositories: list[RepositoryPatches], xos_remote_url: str | None) -> int:
        branches = {repository.mapping.local_path: self.find_push_branch(repository.mapping)
                    for repository in repositories}
        failures = [PushFailure(path, "no XOS branch is known for the repository")
                    for path, branch in branches.items() if not branch]
        targets = [PushTarget(project_path=path, local_branch=branch, remote_branch=branch)
                   for path, branch in branches.items() if branch]
        if self.dry_run:
            console.print(f"[blue][DRY RUN] Would push {len(targets)} repositories[/blue]")
        elif targets:
            failures += BranchPusher(self.top, self.max_workers, xos_remote_url).push_all(targets)
            console.print(f"[green]Successfully pushed:[/green] {len(targets) - len(failures)}/{len(branches)} repositories")
        for failure in failures:
            console.print(f"  [red]- {failure.project_path}:[/red] {escape(failure.reason)}")
        return 1 if failures else 0

    def run(self):
        try:
            patch_levels, patches = self.fetch_bulletins()
        except Exception as e:
            console.print(f"[red]Failed to fetch bulletin data: {e}[/red]")
            return 1
        if not patches:
            console.print(f"[yellow]No patches found for Android {self.android_version} in any of the specified bulletins[/yellow]")
            return 0
        console.print(f"[green]Processing {len(patches)} patches for Android {self.android_version}[/green]")
        if self.onto_argument:
            self.onto = OntoTarget.parse(self.onto_argument, self.branch_name_argument,
                                         patch_levels[0].security_patch_level)

        with temporary_manifest(self.top) as manifest_path:
            project_mappings = build_project_mappings(manifest_path)
            self.verbose_print(f"[green]Built {len(project_mappings)} project mappings[/green]")
            repositories = self.group_by_repository(patches, project_mappings)
            xos_remote_url = read_xos_remote_url(manifest_path)

        if self.push_only:
            return self.push(repositories, xos_remote_url)

        results = self.pick_all(repositories) if repositories else []
        self.display_results(results)
        self.print_summary(results)
        console.print("\n[bold green]Everything done.[/bold green]")
        return 1 if any(not result.outcome.succeeded for result in results) else 0


def main():
    switch_off_git_credential_prompts()
    parser = argparse.ArgumentParser(
        description="Cherry-pick security patches from Android Security Bulletins",
        formatter_class=argparse.RawDescriptionHelpFormatter,
        epilog="""
Examples:
  %(prog)s 2025-09-01 --android-version 15          # Cherry-pick patches for Android 15
  %(prog)s 2025-09-01 --android-version 16 --dry-run  # Show what would be cherry-picked
  %(prog)s 2025-09-01 --android-version 15 --push-only  # Only push existing cherry-picks
  %(prog)s 2025-09-01 --android-version 15 --onto aosp/android-16.0.0_r1  # Auto-generated ASB branches
  %(prog)s 2025-07-01 2025-08-01 --android-version 16 --onto aosp/android-16.0.0_r1 --branch-name android-16.0.0_r1-ASB_2025-08-01  # Custom branch name
        """
    )
    parser.add_argument("bulletin_dates", nargs="+", help="One or more bulletin dates in YYYY-MM-DD format")
    parser.add_argument("--android-version", required=True, help="Android version (e.g., 15, 16)")
    parser.add_argument("--dry-run", action="store_true",
                        help="Show what would be done without changing or fetching anything")
    parser.add_argument("-v", "--verbose", action="store_true",
                        help="Show verbose output including detailed progress information")
    parser.add_argument("--workers", type=int, default=4, help="Number of parallel workers (default: 4)")
    parser.add_argument("--push-only", action="store_true", help="Only push repositories, skip cherry-picking")
    parser.add_argument(
        "--onto",
        type=str,
        help="Tag or branch the bulletin branch starts from: a bare name (e.g., android-17.0.0_r1) taken from the "
             "first remote that has it, or remote/name (e.g., aosp/android-17.0.0_r1). "
             "The picks go onto branch '<name>-ASB_<security patch level>', or --branch-name."
    )
    parser.add_argument("--branch-name", type=str,
                        help="Name of the bulletin branch instead of '<name>-ASB_<security patch level>' (needs --onto)")
    parser.add_argument("--force-recreate", action="store_true",
                        help="Recreate the bulletin branch at the --onto start even if it exists (needs --onto)")
    parser.add_argument("--directory", type=str, help="Only process patches for the specified directory (exact match)")

    args = parser.parse_args()
    if not args.onto and (args.branch_name or args.force_recreate):
        parser.error("--branch-name and --force-recreate need --onto")

    try:
        picker = BulletinCherryPicker(
            bulletin_dates=args.bulletin_dates,
            android_version=args.android_version,
            dry_run=args.dry_run,
            max_workers=args.workers,
            push_only=args.push_only,
            onto=args.onto,
            branch_name=args.branch_name,
            force_recreate=args.force_recreate,
            verbose=args.verbose,
            directory_filter=args.directory
        )
        return picker.run()
    except KeyboardInterrupt:
        console.print("\n[red]Aborted by user[/red]")
        return 130


if __name__ == "__main__":
    sys.exit(main())
