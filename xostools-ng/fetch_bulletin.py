#!/usr/bin/env python3
"""
Android Security Bulletin fetcher that extracts patch information as JSON.
Usage: python fetch_bulletin.py 2025-09-01
"""

import sys
import json
import re
import xml.etree.ElementTree as ET
from collections import defaultdict
from concurrent.futures import ThreadPoolExecutor
from dataclasses import dataclass
from enum import Enum, auto
from pathlib import Path
import requests
from bs4 import BeautifulSoup
import git
from rich.console import Console
from rich.markup import escape
from rich.progress import Progress, SpinnerColumn, TextColumn, BarColumn, MofNCompleteColumn, TimeElapsedColumn
from xos_common import get_android_top
from git_credential_prompts import switch_off_git_credential_prompts
from commit_trailers import read_commit_trailers
from patch_commits import fetch_missing_commits

console = Console(stderr=True)


class TableColumn(Enum):
    """The columns of a vulnerability table that patches are read from."""
    VERSIONS = auto()
    CVE = auto()
    REFERENCES = auto()
    TYPE = auto()
    SEVERITY = auto()


@dataclass(frozen=True)
class CommitLink:
    """A link of the bulletin to one commit of one repository."""
    url: str
    repo_url: str
    name: str
    ref: str


@dataclass(frozen=True)
class VulnerabilityRow:
    """The facts of one row of a vulnerability table, shared by every commit the row links to."""
    android_versions: tuple[str, ...] | None
    cve: str | None
    references: tuple[str, ...]
    vulnerability_type: str | None
    severity: str | None


@dataclass(frozen=True)
class BulletinPatch:
    """One commit the bulletin lists as a fix.

    `android_versions` is None when the bulletin names no version for the patch, as for kernel patches; such a
    patch applies to every version.
    """
    url: str
    repo_url: str
    name: str
    ref: str
    component: str
    android_versions: tuple[str, ...] | None
    cve: str | None
    references: tuple[str, ...]
    vulnerability_type: str | None
    severity: str | None

    def applies_to(self, android_version: str) -> bool:
        return self.android_versions is None or android_version in self.android_versions


@dataclass(frozen=True)
class PatchLevel:
    """The patches the bulletin lists under one security patch level."""
    security_patch_level: str
    patches: tuple[BulletinPatch, ...]


def patches_for_android_version(patch_levels: list[PatchLevel], android_version: str) -> list[BulletinPatch]:
    return [patch for level in patch_levels for patch in level.patches if patch.applies_to(android_version)]


def extract_cherry_picked_commit(message):
    """Hash of the commit named by a "(cherry picked from commit ...)" line of the message."""
    match = re.search(r'\(cherry picked from commit ([a-f0-9]{40})\)', message)
    return match.group(1) if match else None


def extract_repo_name_from_url(repo_url):
    """Extract repository name from URL."""
    if '/platform/' not in repo_url:
        return None

    repo_name = repo_url.split('/platform/', 1)[1]
    if repo_name.endswith('.git'):
        repo_name = repo_name[:-4]
    return f"platform/{repo_name}"


def find_local_repo_path(android_top, repo_name):
    """Find local repository path from manifest."""
    default_xml = android_top / '.repo' / 'manifests' / 'default.xml'
    if not default_xml.exists():
        return None

    tree = ET.parse(default_xml)
    root = tree.getroot()

    # Find the project with matching name
    for project in root.findall('project'):
        project_name = project.get('name')
        if project_name == repo_name:
            return project.get('path', project_name)

    return None


def parse_git_url(url):
    """Parse git URL to extract repo and commit info."""
    # Handle different git URL formats:
    # Google: https://android.googlesource.com/platform/frameworks/base/+/ed39b7c3895c8c63a1ccdbcc9783a2d3ca15127f
    # GitLab: https://git.codelinaro.org/clo/la/platform/vendor/qcom-opensource/dpm-commonsys/-/commit/6091318f8b78e24d019aa3533795891d3f16d80d
    # GitHub: https://github.com/owner/repo/commit/abcd1234

    patterns = [
        # Google format: /+/commit_hash
        r'(https://[^/]+/[^/]+(?:/[^/]+)*)/\+/([a-f0-9]+)',
        # GitLab format: /-/commit/commit_hash
        r'(https://[^/]+/[^/]+(?:/[^/]+)*)/-/commit/([a-f0-9]+)',
        # GitHub format: /commit/commit_hash
        r'(https://[^/]+/[^/]+/[^/]+)/commit/([a-f0-9]+)'
    ]

    for pattern in patterns:
        match = re.match(pattern, url)
        if match:
            repo_url = match.group(1)
            commit_ref = match.group(2)

            # Extract repo name from the repo URL path
            repo_path = repo_url.split('/', 3)[-1] if repo_url.count('/') >= 3 else repo_url

            return CommitLink(url=url, repo_url=repo_url, name=repo_path, ref=commit_ref)

    return None


def find_table_column_indices(headers):
    """Find column indices for different data types in table headers."""
    column_indices = {}
    for i, header in enumerate(headers):
        header_lower = header.lower()
        if 'updated aosp versions' in header_lower or 'aosp versions' in header_lower:
            column_indices[TableColumn.VERSIONS] = i
        elif 'cve' in header_lower:
            column_indices[TableColumn.CVE] = i
        elif 'references' in header_lower:
            column_indices[TableColumn.REFERENCES] = i
        elif 'type' in header_lower:
            column_indices[TableColumn.TYPE] = i
        elif 'severity' in header_lower:
            column_indices[TableColumn.SEVERITY] = i
    return column_indices


def parse_android_versions(versions_text):
    """Parse Android versions from text like '15, 16' or '14, 15, 16, 16-qpr2'."""
    android_versions = []
    if versions_text:
        version_parts = [part.strip() for part in versions_text.split(',')]
        for part in version_parts:
            clean_part = part.strip()
            if re.match(r'^\d+(\+|-qpr\d+)?$', clean_part):
                android_versions.append(clean_part)
    return android_versions


def clean_reference_text(ref_text):
    """Clean reference text by removing footnote markers."""
    if not ref_text:
        return []

    # Split by comma if multiple references
    refs = [ref.strip() for ref in ref_text.split(',') if ref.strip()]
    # Clean up footnote markers like [1], [2], [3] etc.
    cleaned_refs = []
    for ref in refs:
        # Remove footnote markers at the end: [1], [2], etc.
        cleaned_ref = re.sub(r'\s*\[\d+\]\s*$', '', ref).strip()
        if cleaned_ref:
            cleaned_refs.append(cleaned_ref)
    return cleaned_refs


def read_cell_text(cells, column_indices, column: TableColumn):
    """Text of the cell in `column`, or None when the table has no such column or the row no such cell."""
    index = column_indices.get(column)
    if index is None or index >= len(cells):
        return None
    return cells[index].get_text(strip=True) or None


def extract_row_information(cells, column_indices):
    """Extract row-level information from table cells."""
    cve = read_cell_text(cells, column_indices, TableColumn.CVE)
    return VulnerabilityRow(
        android_versions=tuple(parse_android_versions(read_cell_text(cells, column_indices, TableColumn.VERSIONS))) or None,
        cve=cve if cve and cve.startswith('CVE-') else None,
        references=tuple(clean_reference_text(read_cell_text(cells, column_indices, TableColumn.REFERENCES))),
        vulnerability_type=read_cell_text(cells, column_indices, TableColumn.TYPE),
        severity=read_cell_text(cells, column_indices, TableColumn.SEVERITY),
    )


def collect_git_links_from_row(cells):
    """Collect all git links from table row cells."""
    git_links = []

    for cell in cells:
        for link in cell.find_all('a', href=True):
            href = link.get('href')

            # Handle relative URLs
            if href.startswith('/'):
                href = f"https://source.android.com{href}"
            elif href.startswith('//'):
                href = f"https:{href}"

            # Check for git source links with commit references
            if '/+/' in href or '/-/commit/' in href or '/commit/' in href:
                git_links.append(href)

    return git_links


def create_patch(link, row, current_component):
    """The bulletin patch of one commit link, with the facts of the row that links to it."""
    return BulletinPatch(
        url=link.url,
        repo_url=link.repo_url,
        name=link.name,
        ref=link.ref,
        component=current_component or 'System',
        android_versions=row.android_versions,
        cve=row.cve,
        references=row.references,
        vulnerability_type=row.vulnerability_type,
        severity=row.severity,
    )


def parse_vulnerability_table(table, current_component):
    """Parse a vulnerability table to extract patches with Android version information."""
    patches = []

    # Find header row
    header_row = table.find('tr')
    if not header_row:
        return patches

    headers = [cell.get_text(strip=True) for cell in header_row.find_all(['th', 'td'])]
    column_indices = find_table_column_indices(headers)

    for row in table.find_all('tr')[1:]:  # Skip header row
        cells = row.find_all(['td', 'th'])
        if len(cells) < len(headers):
            continue

        row_info = extract_row_information(cells, column_indices)
        for href in collect_git_links_from_row(cells):
            link = parse_git_url(href)
            if link and not any(patch.ref == link.ref and patch.name == link.name for patch in patches):
                patches.append(create_patch(link, row_info, current_component))

    return patches


def fetch_bulletin(date_str):
    """Fetch bulletin HTML for given date (format: YYYY-MM-DD)."""
    year = date_str.split('-')[0]
    url = f"https://source.android.com/docs/security/bulletin/{year}/{date_str}"

    console.print(f"[cyan]Fetching bulletin from {url}...[/cyan]")
    try:
        response = requests.get(url, timeout=30)
        response.raise_for_status()
        console.print(f"[green]Successfully fetched bulletin HTML ({len(response.text):,} bytes)[/green]")
        return response.text
    except requests.RequestException as e:
        console.print(f"[red]Error fetching bulletin: {e}[/red]")
        sys.exit(1)


def find_patch_level_headings(soup):
    """Find all security patch level headings in the HTML."""
    patch_level_pattern = re.compile(r'(\d{4}-\d{2}-\d{2})\s+security patch level', re.IGNORECASE)
    patch_level_headings = []

    for heading in soup.find_all(['h2', 'h3', 'h4']):
        heading_text = heading.get_text(strip=True)
        match = patch_level_pattern.search(heading_text)
        if match:
            patch_level_headings.append((heading, match.group(1)))

    return patch_level_headings


def process_patch_level_content(heading, patch_level):
    """Process content for a specific patch level."""
    patch_level_pattern = re.compile(r'(\d{4}-\d{2}-\d{2})\s+security patch level', re.IGNORECASE)
    patches = []
    current_component = None

    # Find content after this heading until next patch level or end
    current = heading.find_next_sibling()

    while current:
        # Check if we hit another patch level heading
        if current.name in ['h2', 'h3', 'h4']:
            next_heading_text = current.get_text(strip=True)
            if patch_level_pattern.search(next_heading_text):
                break
            # This could be a component name
            if current.name == 'h3' or current.name == 'h4':
                current_component = next_heading_text

        # Look for tables containing vulnerability information
        elif current.name == 'table':
            table_patches = parse_vulnerability_table(current, current_component)
            patches.extend(table_patches)

        current = current.find_next_sibling()

    return patches


def extract_patches(html):
    """Extract patch information from bulletin HTML."""
    soup = BeautifulSoup(html, 'html.parser')
    result = []

    console.print("[cyan]Parsing bulletin HTML...[/cyan]")

    # Collect all patch level headings first
    patch_level_headings = find_patch_level_headings(soup)
    console.print(f"[green]Found {len(patch_level_headings)} security patch levels[/green]")

    # Process each patch level with progress
    with Progress(
        SpinnerColumn(),
        TextColumn("[progress.description]{task.description}"),
        BarColumn(),
        MofNCompleteColumn(),
        TimeElapsedColumn(),
        console=console
    ) as progress:

        patch_level_task = progress.add_task(
            "[cyan]Processing patch levels",
            total=len(patch_level_headings)
        )

        for heading, patch_level in patch_level_headings:
            progress.update(patch_level_task, description=f"[cyan]Processing {patch_level}")

            patches = process_patch_level_content(heading, patch_level)

            if patches:
                result.append(PatchLevel(security_patch_level=patch_level, patches=tuple(patches)))
                progress.update(patch_level_task, description=f"[green]{patch_level}: {len(patches)} patches extracted")
            else:
                progress.update(patch_level_task, description=f"[yellow]{patch_level}: No applicable patches")

            progress.update(patch_level_task, advance=1)

    total_patches = sum(len(level.patches) for level in result)
    console.print(f"[green]Extracted {total_patches} patches total across {len(result)} patch levels[/green]")
    return result


def get_bulletin_patches(date_str) -> list[PatchLevel]:
    """The patches of the bulletin of a date (YYYY-MM-DD format), as the bulletin lists them."""
    if not re.match(r'\d{4}-\d{2}-\d{2}', date_str):
        raise ValueError("Date must be in YYYY-MM-DD format")

    html = fetch_bulletin(date_str)
    patches = extract_patches(html)
    return patches


@dataclass(frozen=True)
class PatchCommit:
    """What the commit of a bulletin patch says about itself."""
    title: str
    trailers: dict[str, list[str]]
    cherry_picked_from: str | None


def read_repository_commits(android_top: Path, repo_url: str, refs: list[str]):
    """Read the patch commits of one bulletin repository from its checkout in the tree, fetching the missing ones.

    Returns the commits read, by hash, and the commits that could not be fetched. A repository the tree does not
    contain gives neither.
    """
    repo_name = extract_repo_name_from_url(repo_url)
    local_path = find_local_repo_path(android_top, repo_name) if repo_name else None
    if not local_path or not (android_top / local_path / '.git').exists():
        return {}, []

    repo = git.Repo(android_top / local_path)
    failures = fetch_missing_commits(repo, repo_url, refs)
    failed_refs = {failure.ref for failure in failures}
    fetched = {ref: repo.commit(ref) for ref in refs if ref not in failed_refs}
    trailers_by_sha = {commit.sha: commit
                       for commit in read_commit_trailers(repo, [commit.hexsha for commit in fetched.values()])}
    commits = {ref: PatchCommit(title=commit.summary, trailers=trailers_by_sha[commit.hexsha].trailers,
                                cherry_picked_from=extract_cherry_picked_commit(commit.message))
               for ref, commit in fetched.items()}
    return commits, failures


def read_patch_commits(patch_levels: list[PatchLevel]):
    """Read the commit of every patch, the repositories in parallel.

    Returns the commits read, by repository URL and hash, and the commits that could not be fetched.
    """
    refs_by_repo = defaultdict(list)
    for level in patch_levels:
        for patch in level.patches:
            refs_by_repo[patch.repo_url].append(patch.ref)

    android_top = get_android_top()
    commits = {}
    failures = []
    with Progress(
        SpinnerColumn(),
        TextColumn("[progress.description]{task.description}"),
        BarColumn(),
        MofNCompleteColumn(),
        TimeElapsedColumn(),
        console=console
    ) as progress, ThreadPoolExecutor() as pool:
        repo_task = progress.add_task("[cyan]Reading patch commits", total=len(refs_by_repo))
        reads = {repo_url: pool.submit(read_repository_commits, android_top, repo_url, list(dict.fromkeys(refs)))
                 for repo_url, refs in refs_by_repo.items()}
        for repo_url, read in reads.items():
            repo_commits, repo_failures = read.result()
            commits.update({(repo_url, ref): commit for ref, commit in repo_commits.items()})
            failures.extend(repo_failures)
            progress.advance(repo_task)
    return commits, failures


def patch_to_json(patch: BulletinPatch, commit: PatchCommit | None):
    """The JSON object of one patch, with what its commit says when the commit was read."""
    entry = {
        "url": patch.url,
        "repo": patch.repo_url,
        "name": patch.name,
        "ref": patch.ref,
        "android_versions": list(patch.android_versions) if patch.android_versions is not None else None,
        "component": patch.component,
        "cve": patch.cve,
        "references": list(patch.references),
        "type": patch.vulnerability_type,
        "severity": patch.severity,
    }
    if commit:
        entry["title"] = commit.title
        entry["metadata"] = commit.trailers
        if commit.cherry_picked_from:
            entry["cherry_picked_from"] = commit.cherry_picked_from
    return entry


def main():
    switch_off_git_credential_prompts()
    if len(sys.argv) != 2:
        print("Usage: python fetch_bulletin.py YYYY-MM-DD", file=sys.stderr)
        print("Example: python fetch_bulletin.py 2025-09-01", file=sys.stderr)
        sys.exit(1)

    date_str = sys.argv[1]

    # Validate date format
    if not re.match(r'\d{4}-\d{2}-\d{2}', date_str):
        print("Error: Date must be in YYYY-MM-DD format", file=sys.stderr)
        sys.exit(1)

    patch_levels = get_bulletin_patches(date_str)
    commits, failures = read_patch_commits(patch_levels)
    for failure in failures:
        console.print(f"[red]✗[/red] git fetch {escape(failure.repo_url)} {failure.ref} failed: {escape(failure.git_stderr)}")

    print(json.dumps([
        {
            "security_patch_level": level.security_patch_level,
            "patches": [patch_to_json(patch, commits.get((patch.repo_url, patch.ref))) for patch in level.patches],
        }
        for level in patch_levels
    ], indent=2))
    if failures:
        sys.exit(1)


if __name__ == "__main__":
    main()
