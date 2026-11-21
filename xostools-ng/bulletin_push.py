# SPDX-FileCopyrightText: The halogenOS Project
# SPDX-License-Identifier: Apache-2.0
"""Push the branches the bulletin picker worked on to the XOS remote."""

import re
from concurrent.futures import ThreadPoolExecutor, as_completed
from dataclasses import dataclass
from pathlib import Path

import git
from rich.markup import escape
from rich.progress import Progress, SpinnerColumn, TextColumn, BarColumn, MofNCompleteColumn, TimeElapsedColumn

from xos_common import (
    ForgejoError,
    ManifestParser,
    console,
    create_xos_repo,
    forgejo_client,
    get_project_path,
    safe_add_or_update_remote,
    truncate_project_name,
)

XOS_REMOTE = "XOS"


@dataclass(frozen=True)
class PushTarget:
    """A local branch of one repository and the branch of the XOS remote it goes to."""
    project_path: str
    local_branch: str
    remote_branch: str


@dataclass(frozen=True)
class PushFailure:
    project_path: str
    reason: str


def read_xos_remote_url(manifest_path: Path) -> str | None:
    """Fetch URL of the XOS remote in the manifest."""
    xos_remote_config = ManifestParser(manifest_path).get_remote_config(XOS_REMOTE)
    return xos_remote_config.get('fetch') if xos_remote_config else None


def convert_https_to_ssh_url(https_url: str) -> str:
    """Convert HTTPS Git URL to SSH format for pushing: https://domain.com/group -> git@domain.com:group."""
    match = re.match(r'https://([^/]+)/(.+)', https_url)
    return f"git@{match.group(1)}:{match.group(2)}" if match else https_url


class BranchPusher:
    def __init__(self, top: Path, max_workers: int, xos_remote_url: str | None):
        self.top = top
        self.max_workers = max_workers
        self.xos_remote_url = xos_remote_url
        self.forgejo = forgejo_client()

    def ensure_remote_repository_exists(self, target: PushTarget) -> bool:
        """Create the repository on the XOS remote if it does not exist."""
        if not self.xos_remote_url:
            return True
        repo_name = get_project_path(target.project_path)
        if self.forgejo.repository_exists(repo_name):
            return True
        console.print(f"[yellow]Repository {repo_name} does not exist, creating...[/yellow]")
        if not create_xos_repo(self.forgejo, repo_name):
            return False
        console.print(f"[green]✓[/green] Created repository {repo_name}")
        return True

    def ensure_local_push_branch(self, repo: git.Repo, target: PushTarget):
        """Create the local branch to push at HEAD when it is missing.

        Newly tracked repositories that received picks are left on a detached HEAD, since repo-managed AOSP
        checkouts have no local XOS branch. Nothing that already exists moves.
        """
        if any(branch.name == target.local_branch for branch in repo.branches):
            return
        repo.git.branch(target.local_branch, 'HEAD')
        console.print(f"  [blue]→[/blue] {target.project_path}: created local branch {target.local_branch} at HEAD")

    def find_or_add_xos_remote(self, repo: git.Repo, target: PushTarget) -> git.Remote:
        if XOS_REMOTE in [remote.name for remote in repo.remotes]:
            return repo.remote(XOS_REMOTE)
        if not self.xos_remote_url:
            raise ValueError(f"remote '{XOS_REMOTE}' not configured in repository")
        xos_url = f"{convert_https_to_ssh_url(self.xos_remote_url)}/{get_project_path(target.project_path)}"
        remote = safe_add_or_update_remote(repo, XOS_REMOTE, xos_url)
        console.print(f"[blue]→[/blue] {target.project_path}: Added {XOS_REMOTE} remote {xos_url}")
        return remote

    def push(self, target: PushTarget, progress, push_task) -> PushFailure | None:
        try:
            if not self.ensure_remote_repository_exists(target):
                return PushFailure(target.project_path, "Failed to create repository")

            repo = git.Repo(self.top / target.project_path)
            self.ensure_local_push_branch(repo, target)
            progress.update(push_task, description=f"[yellow]Pushing {truncate_project_name(target.project_path)} to {XOS_REMOTE}")
            remote = self.find_or_add_xos_remote(repo, target)

            push_ref = f"{target.local_branch}:{target.remote_branch}"
            console.print(f"  [blue]→[/blue] {target.project_path}: git push {XOS_REMOTE} {push_ref}")
            try:
                push_url = repo.git.config('--get', f'remote.{XOS_REMOTE}.pushurl')
            except git.exc.GitCommandError:
                push_url = remote.url

            _status, _stdout, stderr = repo.git.push(push_url, push_ref, '--progress', with_extended_output=True)
            console.print(f"[green]✓[/green] {target.project_path}: Pushed successfully")
            for line in stderr.split('\n'):
                if line.strip() and ('Enumerating' in line or 'Counting' in line or 'Writing' in line or 'Total' in line):
                    console.print(f"    [dim]{target.project_path}:[/dim] {escape(line)}")
            return None
        except (git.exc.GitCommandError, ValueError, ForgejoError) as error:
            console.print(f"[red]✗[/red] {target.project_path}: Push failed: {escape(str(error))}")
            return PushFailure(target.project_path, str(error))
        finally:
            progress.update(push_task, advance=1)

    def push_all(self, targets: list[PushTarget]) -> list[PushFailure]:
        console.print(f"\n[bold cyan]Pushing {len(targets)} repositories with new cherry-picks...[/bold cyan]")
        with Progress(
            SpinnerColumn(),
            TextColumn("[progress.description]{task.description}"),
            BarColumn(),
            MofNCompleteColumn(),
            TimeElapsedColumn(),
            console=console
        ) as progress, ThreadPoolExecutor(max_workers=min(self.max_workers, len(targets))) as executor:
            push_task = progress.add_task("[cyan]Pushing changes", total=len(targets))
            futures = [executor.submit(self.push, target, progress, push_task) for target in targets]
            return [failure for future in as_completed(futures) if (failure := future.result())]
