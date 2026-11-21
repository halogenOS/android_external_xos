# SPDX-FileCopyrightText: The halogenOS Project
# SPDX-License-Identifier: Apache-2.0
"""Read the trailers of commits through git's own trailer parser."""

from collections import defaultdict
from collections.abc import Iterable
from dataclasses import dataclass

import git

# Trailer keys that AOSP commits carry. git accepts the last paragraph of a message as a trailer block only when it
# holds a trailer git knows; naming these keys lets it accept blocks that also hold lines such as
# "(cherry picked from <url>)".
AOSP_TRAILER_KEYS = ("Bug", "Change-Id", "Test", "Flag", "Merged-In", "Cherrypick-From")

_FIELD_SEPARATOR = '\x1f'
_RECORD_SEPARATOR = '\x1e'
_TRAILER_SEPARATOR = '\x00'


def _format_escape(character: str) -> str:
    return f'%x{ord(character):02x}'


_LOG_FORMAT = _format_escape(_FIELD_SEPARATOR).join([
    '%H',
    '%s',
    f'%(trailers:only,unfold,separator={_format_escape(_TRAILER_SEPARATOR)},'
    f'key_value_separator={_format_escape(_FIELD_SEPARATOR)})',
]) + _format_escape(_RECORD_SEPARATOR)


@dataclass(frozen=True)
class CommitTrailers:
    sha: str
    subject: str
    trailers: dict[str, list[str]]


def _read_record(record: str) -> CommitTrailers:
    sha, subject, trailer_text = record.lstrip('\n').split(_FIELD_SEPARATOR, 2)
    trailers = defaultdict(list)
    for trailer in filter(None, trailer_text.split(_TRAILER_SEPARATOR)):
        key, _, value = trailer.partition(_FIELD_SEPARATOR)
        trailers[key].append(value)
    return CommitTrailers(sha=sha, subject=subject, trailers=dict(trailers))


def read_commit_trailers(repo: git.Repo, revisions: Iterable[str]) -> list[CommitTrailers]:
    """Subject and trailers of each commit of `revisions`, in that order, read in one git call."""
    revision_list = list(revisions)
    if not revision_list:
        return []
    config = [option for key in AOSP_TRAILER_KEYS for option in ('-c', f'trailer.{key}.key={key}')]
    output = repo.git.execute(['git', *config, 'log', '--no-walk=unsorted', f'--format={_LOG_FORMAT}', *revision_list],
                              strip_newline_in_stdout=False)
    return [_read_record(record) for record in output.split(_RECORD_SEPARATOR)[:-1]]
