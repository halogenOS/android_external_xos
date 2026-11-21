# SPDX-FileCopyrightText: The halogenOS Project
# SPDX-License-Identifier: Apache-2.0
"""Bring the commits that bulletin patches name into a checkout."""

from collections.abc import Iterable
from dataclasses import dataclass

import git

from xos_common import commit_exists, git_error_output


@dataclass(frozen=True)
class CommitFetchFailure:
    """git could not fetch one patch commit from the repository the bulletin links to."""
    ref: str
    repo_url: str
    git_stderr: str


def _fetch(repo: git.Repo, repo_url: str, refs: list[str]) -> str | None:
    """Fetch `refs` from `repo_url`; git's error output when the fetch failed."""
    try:
        repo.git.fetch('--quiet', repo_url, *refs)
        return None
    except git.exc.GitCommandError as error:
        return git_error_output(error)


def fetch_missing_commits(repo: git.Repo, repo_url: str, refs: Iterable[str]) -> list[CommitFetchFailure]:
    """Fetch the commits among `refs` that the checkout does not have, all in one call.

    When that call fails, each commit is fetched on its own, so only the commits that cannot be fetched are
    reported.
    """
    missing = [ref for ref in dict.fromkeys(refs) if not commit_exists(repo, ref)]
    if not missing or (batch_error := _fetch(repo, repo_url, missing)) is None:
        return []
    if len(missing) == 1:
        return [CommitFetchFailure(missing[0], repo_url, batch_error)]
    return [CommitFetchFailure(ref, repo_url, error)
            for ref in missing
            if (error := _fetch(repo, repo_url, [ref])) is not None]
