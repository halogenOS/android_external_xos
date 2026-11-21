# SPDX-FileCopyrightText: The halogenOS Project
# SPDX-License-Identifier: Apache-2.0
"""What a checkout already has of the bulletin patches of its repository, and what is left to pick.

The plan reads the checkout and changes nothing, so a dry run and a real run decide alike.
"""

import re
from collections import defaultdict
from dataclasses import dataclass, replace
from datetime import datetime
from enum import Enum, auto

import git

from commit_trailers import CommitTrailers, read_commit_trailers
from fetch_bulletin import BulletinPatch
from marker_commits import Marker

# Trailer keys that carry the identity of a fix across its re-picks onto release branches.
CHANGE_ID_TRAILER = "Change-Id"
BUG_TRAILER = "Bug"

# Bracketed tags Google leaves on the subject of merge and backport variants, such as [DO NOT MERGE].
_SUBJECT_TAGS_RE = re.compile(r'^\s*(\[[^\]]+\]\s*)+')
_BUG_LIST_SEPARATOR_RE = re.compile(r'[,\s]+')
# The line git revert writes into the message of a revert.
_REVERTS_COMMIT_RE = re.compile(r'^This reverts commit ([0-9a-f]{40})', re.MULTILINE)
# The subject Gerrit gives a revert: Revert "<subject>", and Revert^<n> "<subject>" for the n-th revert in a chain.
_REVERT_SUBJECT_RE = re.compile(r'^Revert(?:\^(\d+))? "(.*)"$')


def normalize_subject(subject: str) -> str:
    return _SUBJECT_TAGS_RE.sub('', subject).strip().lower()


def _trailer_values(trailers: dict[str, list[str]], key: str) -> frozenset[str]:
    return frozenset(value for entry in trailers.get(key, ()) for value in _BUG_LIST_SEPARATOR_RE.split(entry) if value)


@dataclass(frozen=True)
class FixIdentity:
    """The parts of a commit that identify the fix it carries."""
    sha: str
    subject: str
    normalized_subject: str
    change_ids: frozenset[str]
    bugs: frozenset[str]

    @classmethod
    def of(cls, commit: CommitTrailers) -> 'FixIdentity':
        return cls(sha=commit.sha, subject=commit.subject, normalized_subject=normalize_subject(commit.subject),
                   change_ids=_trailer_values(commit.trailers, CHANGE_ID_TRAILER),
                   bugs=_trailer_values(commit.trailers, BUG_TRAILER))

    def carries_same_fix(self, other: 'FixIdentity') -> bool:
        """Same subject apart from bracketed tags, and a shared Change-Id or Bug."""
        return (bool(self.normalized_subject) and self.normalized_subject == other.normalized_subject
                and bool(self.change_ids & other.change_ids or self.bugs & other.bugs))

    @property
    def search_keys(self) -> frozenset[str]:
        return self.change_ids | self.bugs


class PlannedAction(Enum):
    SKIP_SAME_FIX_IN_BRANCH = auto()
    SKIP_MARKER_IN_BRANCH = auto()
    RECORD_FIX_IN_BASE = auto()
    SKIP_REVERTED_IN_BULLETIN = auto()
    PICK = auto()

    @property
    def changes_branch(self) -> bool:
        """Whether carrying out the action adds a commit to the branch: a pick or a marker commit."""
        return self in (PlannedAction.PICK, PlannedAction.RECORD_FIX_IN_BASE)


@dataclass(frozen=True)
class FixPlan:
    """What to do with one fix: its variants, oldest first, the action, and the facts the action rests on.

    `in_ancestry_loop` marks a fix to pick that follows other fixes to pick in a loop, so that its place among them
    was chosen by author date, not by ancestry.
    """
    variants: tuple[BulletinPatch, ...]
    action: PlannedAction
    deciding_variant: BulletinPatch
    found_commit: str | None
    in_ancestry_loop: bool = False


@dataclass(frozen=True)
class RepositoryHistory:
    """The commits that name a Change-Id or Bug of the patches or carry a marker title, newest first, split into
    those the branch added on top of its base and those of the base."""
    in_branch: tuple[FixIdentity, ...]
    in_base: tuple[FixIdentity, ...]


def _read_identities(repo: git.Repo, patterns: list[str], revision_range: str) -> tuple[FixIdentity, ...]:
    if not patterns:
        return ()
    shas = repo.git.log('--format=%H', '--fixed-strings', *(f'--grep={pattern}' for pattern in patterns),
                        revision_range).split()
    return tuple(FixIdentity.of(commit) for commit in read_commit_trailers(repo, shas))


def read_history(repo: git.Repo, identities: list[FixIdentity], base: str | None, tip: str) -> RepositoryHistory:
    """Walk the history once for the base and once for the branch, for all patches of the repository together.

    Without a base, the whole history of the tip counts as the branch.
    """
    patterns = sorted(set().union(*(identity.search_keys for identity in identities))
                      | {marker.title(identity.subject) for identity in identities for marker in Marker})
    if base is None:
        return RepositoryHistory(in_branch=_read_identities(repo, patterns, tip), in_base=())
    return RepositoryHistory(in_branch=_read_identities(repo, patterns, f'{base}..{tip}'),
                             in_base=_read_identities(repo, patterns, base))


def group_variants(patches: list[BulletinPatch], identities: dict[str, FixIdentity]) -> list[list[BulletinPatch]]:
    """Collapse patches that carry the same fix into groups, in first-seen order. Transitive: A~B and B~C puts all
    three together even if A and C share no id. A patch listed twice is kept once."""
    groups: list[list[BulletinPatch]] = []
    seen_refs = set()
    for patch in patches:
        if patch.ref in seen_refs:
            continue
        seen_refs.add(patch.ref)
        identity = identities[patch.ref]
        group = next((group for group in groups
                      if any(member.ref == patch.ref or identities[member.ref].carries_same_fix(identity)
                             for member in group)), None)
        if group is None:
            groups.append([patch])
        else:
            group.append(patch)
    return groups


def _read_ancestors(repo: git.Repo, commits: dict[str, git.Commit]) -> dict[str, frozenset[str]]:
    """For each ref of `commits`, the refs among them whose commits are ancestors of its commit.

    One walk of the history from all the commits, children before parents. Every commit on a path between two of them
    descends from the older one and is shown before it, so the walk stops once it has shown all of them.
    """
    if not commits:
        return {}
    bits = {commit.hexsha: 1 << index for index, commit in enumerate(commits.values())}
    # The bits of the walked commits that descend from each commit not shown yet.
    descendant_bits_by_pending: defaultdict[str, int] = defaultdict(int)
    descendant_bits: dict[str, int] = {}
    walk = repo.git.rev_list('--topo-order', '--parents', *bits, as_process=True)
    for line in walk.stdout:
        sha, *parents = line.decode().split()
        below = descendant_bits_by_pending.pop(sha, 0)
        if sha in bits:
            descendant_bits[sha] = below
            if len(descendant_bits) == len(bits):
                break
            below |= bits[sha]
        for parent in parents:
            descendant_bits_by_pending[parent] |= below
    else:
        # git ended before showing all the commits it started from, which only a failure does.
        walk.wait()
    return {ref: frozenset(other for other, other_commit in commits.items()
                           if descendant_bits[other_commit.hexsha] & bits[commit.hexsha])
            for ref, commit in commits.items()}


def _read_changed_paths(repo: git.Repo, commits: dict[str, git.Commit]) -> dict[str, frozenset[str]]:
    """For each ref of `commits`, the paths its commit changes."""
    return {ref: frozenset(filter(None, repo.git.diff_tree('--no-commit-id', '--name-only', '-r', '-z', '--root',
                                                           commit.hexsha).split('\0')))
            for ref, commit in commits.items()}


def _builds_on(fix: FixPlan, other: FixPlan, ancestors: dict[str, frozenset[str]]) -> bool:
    """Whether a variant of `other` is an ancestor of a variant of `fix`. Every variant counts, since the variants of a
    fix sit on different release branches and only some of them share history with the other fixes."""
    return any(ancestor.ref in ancestors[variant.ref] for ancestor in other.variants for variant in fix.variants)


def _changes_a_path_of(fix: FixPlan, other: FixPlan, changed_paths: dict[str, frozenset[str]]) -> bool:
    def paths(plan: FixPlan) -> frozenset[str]:
        return frozenset().union(*(changed_paths[variant.ref] for variant in plan.variants))
    return not paths(fix).isdisjoint(paths(other))


def _must_follow(fix: FixPlan, other: FixPlan, ancestors: dict[str, frozenset[str]],
                 changed_paths: dict[str, frozenset[str]]) -> bool:
    """Whether `fix` changes a file that `other` changes, and builds on `other` on some release branch and never the
    other way round. On a release branch every earlier commit is an ancestor of every later one, so ancestry orders
    fixes of unrelated files too. Two fixes that landed in both orders, one order on each of two release branches, get
    no order from their ancestry."""
    return (_changes_a_path_of(fix, other, changed_paths)
            and _builds_on(fix, other, ancestors) and not _builds_on(other, fix, ancestors))


def _reachable(start: FixPlan, edges: dict[FixPlan, set[FixPlan]]) -> set[FixPlan]:
    reached: set[FixPlan] = set()
    unvisited = [start]
    while unvisited:
        for other in edges[unvisited.pop()] - reached:
            reached.add(other)
            unvisited.append(other)
    return reached


def _order_picks(picks: list[FixPlan], ancestors: dict[str, frozenset[str]], changed_paths: dict[str, frozenset[str]],
                 authored: dict[str, datetime]) -> list[FixPlan]:
    """Order fixes so each comes after every fix it must follow, with the variant ancestry given by `ancestors`, the
    changed paths by `changed_paths` and the author dates by `authored`, all by ref.

    Three or more fixes that landed in different orders on three or more release branches can still follow each other
    in a loop. The fixes of a loop, a strongly connected component of the fixes they follow, go together, ordered
    among themselves by author date and marked as such. A fix in no loop is a component of its own. Among the
    components whose fixes follow only fixes already placed, the one authored first goes next, as upstream sequenced
    them.
    """
    position = {fix: index for index, fix in enumerate(picks)}
    follows = {fix: {other for other in picks if other != fix and _must_follow(fix, other, ancestors, changed_paths)}
               for fix in picks}
    reaches = {fix: _reachable(fix, follows) for fix in picks}
    component_of = {fix: frozenset({fix} | {other for other in reaches[fix] if fix in reaches[other]})
                    for fix in picks}
    components = set(component_of.values())
    components_followed = {component: {component_of[other] for fix in component for other in follows[fix]}
                           - {component} for component in components}

    def authored_first(fix: FixPlan) -> tuple[datetime, int]:
        return min(authored[variant.ref] for variant in fix.variants), position[fix]

    ordered: list[FixPlan] = []
    placed: set[frozenset[FixPlan]] = set()
    while len(placed) < len(components):
        component = min((component for component in components - placed if components_followed[component] <= placed),
                        key=lambda component: min(map(authored_first, component)))
        placed.add(component)
        ordered += [replace(fix, in_ancestry_loop=len(component) > 1) for fix in sorted(component, key=authored_first)]
    return ordered


def _plan_group(group: list[BulletinPatch], identities: dict[str, FixIdentity], history: RepositoryHistory) -> FixPlan:
    variants = tuple(group)
    for patch in group:
        identity = identities[patch.ref]
        marker_titles = {marker.title(identity.subject) for marker in Marker}
        for found in history.in_branch:
            if found.subject in marker_titles:
                return FixPlan(variants, PlannedAction.SKIP_MARKER_IN_BRANCH, patch, found.sha)
            if found.carries_same_fix(identity):
                return FixPlan(variants, PlannedAction.SKIP_SAME_FIX_IN_BRANCH, patch, found.sha)
        for found in history.in_base:
            if found.carries_same_fix(identity):
                return FixPlan(variants, PlannedAction.RECORD_FIX_IN_BASE, patch, found.sha)
    return FixPlan(variants, PlannedAction.PICK, group[0], None)


def _reverted_subject(subject: str) -> str | None:
    """The subject of the commit a revert subject names: X for Revert "X", Revert "X" for Revert^2 "X", and so on."""
    if not (match := _REVERT_SUBJECT_RE.match(subject)):
        return None
    depth, reverted = int(match[1] or 1), match[2]
    if depth == 1:
        return reverted
    return f'Revert "{reverted}"' if depth == 2 else f'Revert^{depth - 1} "{reverted}"'


def _reverts(reverting: FixPlan, reverted: FixPlan, commits: dict[str, git.Commit]) -> bool:
    """Whether a variant of `reverting` reverts a variant of `reverted`: its message names the reverted commit, as git
    revert writes it, or its subject names the reverted subject as Gerrit writes it for a reverted submission."""
    reverted_shas = {commits[variant.ref].hexsha for variant in reverted.variants}
    reverted_subjects = {normalize_subject(commits[variant.ref].summary) for variant in reverted.variants}
    for variant in reverting.variants:
        commit = commits[variant.ref]
        if reverted_shas.intersection(_REVERTS_COMMIT_RE.findall(commit.message)):
            return True
        if (subject := _reverted_subject(commit.summary)) and normalize_subject(subject) in reverted_subjects:
            return True
    return False


def _cancel_reverted_picks(plans: list[FixPlan], commits: dict[str, git.Commit]) -> list[FixPlan]:
    """Skip a fix to pick together with the fix to pick that reverts it, since picking both leaves the tree as it
    was. Only plain pairs are cancelled: a fix that reverts another fix of the bulletin and is reverted itself, or is
    reverted by more than one, is left to the picks."""
    picks = [index for index, plan in enumerate(plans) if plan.action is PlannedAction.PICK]
    revert_pairs = [(reverted, reverting) for reverting in picks for reverted in picks
                    if reverted != reverting and _reverts(plans[reverting], plans[reverted], commits)]
    involved = [index for pair in revert_pairs for index in pair]
    partners = {}
    for reverted, reverting in revert_pairs:
        if involved.count(reverted) == 1 and involved.count(reverting) == 1:
            partners[reverted] = plans[reverting].deciding_variant.ref
            partners[reverting] = plans[reverted].deciding_variant.ref
    return [replace(plan, action=PlannedAction.SKIP_REVERTED_IN_BULLETIN, found_commit=partners[index])
            if index in partners else plan for index, plan in enumerate(plans)]


def plan_fixes(repo: git.Repo, patches: list[BulletinPatch], base: str | None, tip: str) -> list[FixPlan]:
    """Plan every fix among `patches`, whose commits the checkout has, against the branch at `tip` that starts at
    `base`, in the order the fixes are to be picked."""
    commits = {patch.ref: repo.commit(patch.ref) for patch in patches}
    trailers_by_sha = {commit.sha: commit
                       for commit in read_commit_trailers(repo, [commit.hexsha for commit in commits.values()])}
    identities = {ref: FixIdentity.of(trailers_by_sha[commit.hexsha]) for ref, commit in commits.items()}
    groups = group_variants(patches, identities)
    for group in groups:
        group.sort(key=lambda patch: commits[patch.ref].committed_datetime)
    history = read_history(repo, list(identities.values()), base, tip)
    plans = _cancel_reverted_picks([_plan_group(group, identities, history) for group in groups], commits)
    # Only picks can conflict through their place in the order, so the other fixes keep theirs.
    picks = [plan for plan in plans if plan.action is PlannedAction.PICK]
    pick_commits = {variant.ref: commits[variant.ref] for plan in picks for variant in plan.variants}
    ordered_picks = iter(_order_picks(picks, _read_ancestors(repo, pick_commits),
                                      _read_changed_paths(repo, pick_commits),
                                      {ref: commit.authored_datetime for ref, commit in pick_commits.items()}))
    return [next(ordered_picks) if plan.action is PlannedAction.PICK else plan for plan in plans]
