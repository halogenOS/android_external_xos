# SPDX-FileCopyrightText: The halogenOS Project
# SPDX-License-Identifier: Apache-2.0
"""Empty commits that record what became of a bulletin patch without picking it."""

from enum import Enum

import git


class Marker(Enum):
    """The kinds of record, with the tag their titles start with."""
    ALREADY_APPLIED = "[ALREADY APPLIED]"
    NO_CHANGE = "[NO CHANGE]"

    def title(self, patch_title: str) -> str:
        return f"{self.value} {patch_title}"


def create_marker_commit(repo: git.Repo, marker: Marker, patch: git.Commit, reason: str) -> str:
    """Commit an empty record of `patch` under its author and author date and return its hash.

    --only without paths keeps changes staged in the checkout out of the record.
    """
    message = f"{marker.title(patch.summary)}\n\n{reason}\nCherry-picked from: {patch.hexsha}"
    repo.git.commit('--allow-empty', '--only', '-m', message,
                    f'--author={patch.author.name} <{patch.author.email}>',
                    f'--date={patch.authored_datetime.isoformat()}')
    return repo.head.commit.hexsha
