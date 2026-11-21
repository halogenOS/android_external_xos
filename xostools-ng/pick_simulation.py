# SPDX-FileCopyrightText: The halogenOS Project
# SPDX-License-Identifier: Apache-2.0
"""Predict what a sequence of cherry-picks would do, without touching the checkout.

git merge-tree applies each pick to a tree with the same merge as git cherry-pick. The objects it writes go into a
temporary object directory that borrows the repository's objects and is removed afterwards.
"""

import os
import tempfile
from collections.abc import Iterator
from contextlib import contextmanager
from enum import Enum, auto
from pathlib import Path

import git

# git merge-tree --write-tree exits with this status when the merge has conflicts.
MERGE_TREE_CONFLICT = 1


class SimulatedPick(Enum):
    APPLIES = auto()
    CHANGES_NOTHING = auto()
    CONFLICTS = auto()


class PickSimulator:
    """The tree the picks so far would leave, starting from the tree of a commit."""

    def __init__(self, repo: git.Repo, start: str, environment: dict[str, str]):
        self._repo = repo
        self._environment = environment
        self._tree = repo.git.rev_parse(f'{start}^{{tree}}')

    def pick(self, commit: git.Commit) -> SimulatedPick:
        """Apply `commit` onto the current tree as git cherry-pick would, with its first parent as base, and keep the
        result when it applies."""
        status, tree, error = self._repo.git.execute(
            ['git', 'merge-tree', '--write-tree', f'--merge-base={commit.parents[0].hexsha}', self._tree, commit.hexsha],
            env=self._environment, with_extended_output=True, with_exceptions=False)
        if status == MERGE_TREE_CONFLICT:
            return SimulatedPick.CONFLICTS
        if status != 0:
            raise git.exc.GitCommandError(['git', 'merge-tree'], status, error)
        result = tree.split('\n', 1)[0]
        if result == self._tree:
            return SimulatedPick.CHANGES_NOTHING
        self._tree = result
        return SimulatedPick.APPLIES


@contextmanager
def simulate_picks(repo: git.Repo, start: str) -> Iterator[PickSimulator]:
    """A simulator starting at the tree of `start`, writing into an object directory removed on exit."""
    with tempfile.TemporaryDirectory(prefix="pick-simulation-") as objects:
        environment = {**os.environ, 'GIT_OBJECT_DIRECTORY': objects,
                       'GIT_ALTERNATE_OBJECT_DIRECTORIES': str(Path(repo.git_dir, 'objects').resolve())}
        yield PickSimulator(repo, start, environment)
