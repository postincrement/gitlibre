import type { CommitInfo } from "../types/models";
import { isUncommittedCommit } from "./commitGraphLayout";

export interface RevisionCompare {
  from: CommitInfo;
  to: CommitInfo;
}

function revisionLabel(commit: CommitInfo): string {
  return isUncommittedCommit(commit) ? "Uncommitted changes" : commit.shortId;
}

export function compareSubject(compare: RevisionCompare): string {
  return `Changes from ${revisionLabel(compare.from)} to ${revisionLabel(compare.to)}`;
}

export function compareCommitInfo(compare: RevisionCompare): CommitInfo {
  return {
    id: `compare:${compare.from.id}:${compare.to.id}`,
    shortId: `${revisionLabel(compare.from)}..${revisionLabel(compare.to)}`,
    parents: [],
    subject: compareSubject(compare),
    body: "",
    authorName: "",
    authorEmail: "",
    authoredAt: "",
    refs: [],
  };
}

/** Oldest selected commit → newest selected commit, with the working tree last. */
export function orderCompareEnds(
  selected: CommitInfo[],
  graphCommits: CommitInfo[],
): RevisionCompare | null {
  if (selected.length !== 2) return null;

  const indexById = new Map(graphCommits.map((commit, index) => [commit.id, index]));
  const rank = (commit: CommitInfo): number => {
    if (isUncommittedCommit(commit)) return -1;
    const index = indexById.get(commit.id);
    if (index != null) return index;
    return Number.MAX_SAFE_INTEGER;
  };

  const ordered = [...selected].sort((a, b) => {
    const rankDiff = rank(b) - rank(a);
    if (rankDiff !== 0) return rankDiff;
    return (a.authoredAt || a.id).localeCompare(b.authoredAt || b.id);
  });

  const from = ordered[0];
  const to = ordered[ordered.length - 1];
  if (!from || !to || from.id === to.id) return null;
  return { from, to };
}
