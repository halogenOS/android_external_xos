# SPDX-FileCopyrightText: The halogenOS Project
# SPDX-License-Identifier: Apache-2.0
"""The branch a bulletin is picked onto, and the tag or branch it starts from."""

from dataclasses import dataclass
from enum import Enum, auto
from pathlib import Path

import git

from xos_common import commit_exists, ensure_aosp_remote, setup_tracked_project_branch

# git ls-remote --exit-code exits with this status when the remote has none of the refs asked for.
LS_REMOTE_NO_MATCH = 2


class BranchSetup(Enum):
    """What the setup did with the bulletin branch of a repository."""
    KEPT = auto()
    CREATED = auto()
    RECREATED = auto()


class OntoStartMissing(Exception):
    """No remote of the repository has the tag or branch the bulletin branch starts from."""

    def __init__(self, onto: str, detail: str | None = None):
        super().__init__(f"no remote has {onto}" + (f": {detail}" if detail else ""))


@dataclass(frozen=True)
class OntoTarget:
    """--onto read once: the tag or branch the bulletin branch starts from, on one remote or on any, and the name
    of the bulletin branch."""
    remote: str | None
    name: str
    branch_name: str

    @classmethod
    def parse(cls, onto: str, branch_name: str | None, security_patch_level: str) -> 'OntoTarget':
        remote, _, name = onto.partition('/') if '/' in onto else ('', '', onto)
        return cls(remote=remote or None, name=name,
                   branch_name=branch_name or f"{name}-ASB_{security_patch_level}")

    @property
    def spelled(self) -> str:
        return f"{self.remote}/{self.name}" if self.remote else self.name

    def _remote_names(self, repo: git.Repo) -> list[str]:
        return [self.remote] if self.remote else [remote.name for remote in repo.remotes]

    def find_local_start(self, repo: git.Repo) -> str | None:
        """The ref of the checkout that holds the start: the tag, a remote-tracking branch of a remote in order of
        the configuration, or for a bare name the local branch of that name."""
        candidates = [f'refs/tags/{self.name}',
                      *(f'refs/remotes/{remote}/{self.name}' for remote in self._remote_names(repo))]
        if not self.remote:
            candidates.append(f'refs/heads/{self.name}')
        return next((ref for ref in candidates if commit_exists(repo, ref)), None)

    def fetch_start(self, repo: git.Repo, aosp_name: str) -> str | None:
        """Fetch the start from the first remote that has it and return its local ref. A tag already present is
        used as it is, since tags do not move. None when no remote has it; a failing remote raises git's error."""
        tag = f'refs/tags/{self.name}'
        if commit_exists(repo, tag):
            return tag
        remotes = ([ensure_aosp_remote(repo, aosp_name) if self.remote == 'aosp' else repo.remote(self.remote)]
                   if self.remote else repo.remotes)
        for remote in remotes:
            tracking_branch = f'refs/remotes/{remote.name}/{self.name}'
            for remote_ref, local_ref in ((tag, tag), (f'refs/heads/{self.name}', tracking_branch)):
                if _remote_has(repo, remote.name, remote_ref):
                    remote.fetch(refspec=f'+{remote_ref}:{local_ref}')
                    return local_ref
        return None

    def set_up_branch(self, repo: git.Repo, project_path: Path, local_path: str, aosp_name: str,
                      force_recreate: bool) -> BranchSetup:
        """Check out the bulletin branch: the existing one unless `force_recreate`, otherwise one at the start.

        A bare name that no remote has is set up as a branch of a newly tracked project, from the revision the
        default manifest gives the project.
        """
        exists = commit_exists(repo, f'refs/heads/{self.branch_name}')
        if exists and not force_recreate:
            repo.git.checkout(self.branch_name)
            return BranchSetup.KEPT

        start = self.fetch_start(repo, aosp_name)
        if start is None:
            if self.remote:
                raise OntoStartMissing(self.spelled)
            created, message = setup_tracked_project_branch(project_path, local_path, self.name)
            if not created:
                raise OntoStartMissing(self.spelled, message)
            start = f'refs/heads/{self.name}'

        repo.git.checkout('-B', self.branch_name, start)
        return BranchSetup.RECREATED if exists else BranchSetup.CREATED

    def predict_tip(self, repo: git.Repo, force_recreate: bool, start: str) -> str:
        """The commit `set_up_branch` would leave checked out, read without changing anything, given the local
        ref of the start."""
        branch = f'refs/heads/{self.branch_name}'
        return branch if not force_recreate and commit_exists(repo, branch) else start


def _remote_has(repo: git.Repo, remote_name: str, ref: str) -> bool:
    try:
        repo.git.ls_remote('--exit-code', remote_name, ref)
        return True
    except git.exc.GitCommandError as error:
        if error.status == LS_REMOTE_NO_MATCH:
            return False
        raise
