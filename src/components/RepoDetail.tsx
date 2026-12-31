import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import type {
  BranchInfo,
  CommitFileChange,
  CommitInfo,
  RepositoryId,
  RepoStatus,
  WorkspaceId,
} from "../types/models";
import * as api from "../lib/api";
import { formatError } from "../lib/formatError";
import type { ContentViewMode } from "../lib/contentView";
import {
  UNCOMMITTED_COMMIT_ID,
  isUncommittedCommit,
  withUncommittedPseudoCommit,
} from "../lib/commitGraphLayout";
import {
  loadSelectedCommit,
  persistSelectedCommit,
} from "../lib/commitSelection";
import { isAdditiveSelectEvent } from "../lib/selectionModifiers";
import {
  compareCommitInfo,
  orderCompareEnds,
} from "../lib/revisionCompare";
import {
  clampDetailPaneHeight,
  loadDetailPaneHeight,
  persistDetailPaneHeight,
} from "../lib/detailSplit";
import { CommitGraph, type CommitContextAction } from "./CommitGraph";
import { CommitFilesPane } from "./CommitFilesPane";
import { PromptModal } from "./Modal";
import { VerticalSplitHandle } from "./VerticalSplitHandle";

const COMMIT_PAGE_SIZE = 100;

const UNCOMMITTED_COMMIT: CommitInfo = {
  id: UNCOMMITTED_COMMIT_ID,
  shortId: "•••••••",
  parents: [],
  subject: "Uncommitted changes",
  body: "",
  authorName: "",
  authorEmail: "",
  authoredAt: "",
  refs: [],
};

interface RepoDetailProps {
  workspaceId: WorkspaceId;
  status: RepoStatus | null;
  branches: BranchInfo[];
  contentView: ContentViewMode;
  /** Changes when the open history or file view should reload. */
  viewGeneration: number;
  /** Changes when the watched work tree or index changes. */
  worktreeGeneration: number;
  /** Bumped when the toolbar Commit button should expand the commit pane. */
  commitComposerRequest?: number;
  /** Called after the commit pane has expanded and focused the message. */
  onCommitComposerFocused?: () => void;
  /** Ask the parent to reload history and the file list. */
  onRefreshViews?: () => void;
  /** Refresh status (and sidebar dirty indicators) after local mutations. */
  onWorkingTreeChanged?: () => void;
  /** Open Settings on the AI tab when a Cursor API key is missing. */
  onOpenAiSettings?: () => void;
}

export function RepoDetail({
  workspaceId,
  status,
  branches,
  contentView,
  viewGeneration,
  worktreeGeneration,
  commitComposerRequest = 0,
  onCommitComposerFocused,
  onRefreshViews,
  onWorkingTreeChanged,
  onOpenAiSettings,
}: RepoDetailProps) {
  const [commits, setCommits] = useState<CommitInfo[]>([]);
  const [loading, setLoading] = useState(false);
  const [loadingMore, setLoadingMore] = useState(false);
  const [hasMore, setHasMore] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [selectedCommits, setSelectedCommits] = useState<CommitInfo[]>([]);
  const selectedCommitsRef = useRef(selectedCommits);
  selectedCommitsRef.current = selectedCommits;
  const selectedCommit = selectedCommits[selectedCommits.length - 1] ?? null;
  const [files, setFiles] = useState<CommitFileChange[]>([]);
  const [filesLoading, setFilesLoading] = useState(false);
  const [filesError, setFilesError] = useState<string | null>(null);
  const [detailHeight, setDetailHeight] = useState(() =>
    loadDetailPaneHeight(workspaceId),
  );
  /** True only when porcelain reports at least one changed path. */
  const [hasUncommittedFiles, setHasUncommittedFiles] = useState(false);
  const [statusFiles, setStatusFiles] = useState<CommitFileChange[]>([]);
  const [statusFilesLoading, setStatusFilesLoading] = useState(false);
  const [statusFilesError, setStatusFilesError] = useState<string | null>(null);
  const loadingMoreRef = useRef(false);
  const splitRef = useRef<HTMLDivElement>(null);
  const detailHeightRef = useRef(detailHeight);
  const [splitHeight, setSplitHeight] = useState(0);
  /** Repo id whose saved commit selection still needs applying. */
  const pendingRestoreRepoRef = useRef<RepositoryId | null>(null);
  const [workingTreeReady, setWorkingTreeReady] = useState(false);
  const [actionBusy, setActionBusy] = useState(false);
  const [prompt, setPrompt] = useState<{
    kind: "tag" | "branch";
    commit: CommitInfo;
  } | null>(null);

  useEffect(() => {
    detailHeightRef.current = detailHeight;
  }, [detailHeight]);

  useEffect(() => {
    setDetailHeight(loadDetailPaneHeight(workspaceId));
  }, [workspaceId]);

  useEffect(() => {
    const split = splitRef.current;
    if (!split) return;
    const update = () => setSplitHeight(split.clientHeight);
    update();
    const observer = new ResizeObserver(update);
    observer.observe(split);
    return () => observer.disconnect();
  }, [status?.repositoryId, contentView]);

  const fittedDetailHeight = clampDetailPaneHeight(detailHeight, splitHeight);

  const selectCommit = useCallback(
    (
      commit: CommitInfo | null,
      event?: { metaKey: boolean; ctrlKey: boolean },
    ) => {
      if (!commit) {
        setSelectedCommits([]);
        if (status?.repositoryId) {
          persistSelectedCommit(status.repositoryId, null);
        }
        return;
      }
      const prev = selectedCommitsRef.current;
      let next = [commit];
      if (event && isAdditiveSelectEvent(event)) {
        const exists = prev.some((item) => item.id === commit.id);
        if (exists) {
          const remaining = prev.filter((item) => item.id !== commit.id);
          next = remaining.length > 0 ? remaining : prev;
        } else if (prev.length >= 2) {
          // Comparison is limited to two revisions: keep the latest and add this one.
          next = [prev[prev.length - 1]!, commit];
        } else {
          next = [...prev, commit];
        }
      }
      setSelectedCommits(next);
      if (status?.repositoryId) {
        persistSelectedCommit(
          status.repositoryId,
          next[next.length - 1]?.id ?? commit.id,
        );
      }
    },
    [status?.repositoryId],
  );

  const loadInitial = useCallback(async (repositoryId: RepoStatus["repositoryId"]) => {
    setLoading(true);
    setError(null);
    setHasMore(false);
    setFiles([]);
    setFilesError(null);
    try {
      const page = await api.listRepositoryCommits(repositoryId, {
        limit: COMMIT_PAGE_SIZE + 1,
        skip: 0,
      });
      const more = page.length > COMMIT_PAGE_SIZE;
      setCommits(more ? page.slice(0, COMMIT_PAGE_SIZE) : page);
      setHasMore(more);
    } catch (e) {
      setCommits([]);
      setHasMore(false);
      setError(formatError(e));
    } finally {
      setLoading(false);
    }
  }, []);

  const loadMore = useCallback(async () => {
    if (!status?.available || !hasMore || loadingMoreRef.current) return;
    loadingMoreRef.current = true;
    setLoadingMore(true);
    try {
      const page = await api.listRepositoryCommits(status.repositoryId, {
        limit: COMMIT_PAGE_SIZE + 1,
        skip: commits.length,
      });
      const more = page.length > COMMIT_PAGE_SIZE;
      const slice = more ? page.slice(0, COMMIT_PAGE_SIZE) : page;
      setCommits((prev) => {
        const seen = new Set(prev.map((c) => c.id));
        const appended = slice.filter((c) => !seen.has(c.id));
        return appended.length === 0 ? prev : [...prev, ...appended];
      });
      setHasMore(more);
    } catch (e) {
      setError(formatError(e));
      setHasMore(false);
    } finally {
      loadingMoreRef.current = false;
      setLoadingMore(false);
    }
  }, [status?.available, status?.repositoryId, hasMore, commits.length]);

  useEffect(() => {
    if (!status?.available) {
      setCommits([]);
      setError(null);
      setLoading(false);
      setLoadingMore(false);
      setHasMore(false);
      setSelectedCommits([]);
      setFiles([]);
      setWorkingTreeReady(false);
      pendingRestoreRepoRef.current = null;
      return;
    }

    pendingRestoreRepoRef.current = status.repositoryId;
    setWorkingTreeReady(false);
    setSelectedCommits([]);
    setFiles([]);
    void loadInitial(status.repositoryId);
  }, [
    status?.repositoryId,
    status?.available,
    status?.currentBranch,
    status?.detachedHead,
    status?.lastFetchSummary,
    viewGeneration,
    loadInitial,
  ]);

  const statusFilesLoadKeyRef = useRef<string | null>(null);

  useEffect(() => {
    if (!status?.available) {
      statusFilesLoadKeyRef.current = null;
      setHasUncommittedFiles(false);
      setStatusFiles([]);
      setStatusFilesError(null);
      setStatusFilesLoading(false);
      setWorkingTreeReady(false);
      return;
    }

    const loadKey = `${status.repositoryId}:${status.lastFetchSummary ?? ""}:${contentView}`;
    const showLoading = statusFilesLoadKeyRef.current !== loadKey;
    statusFilesLoadKeyRef.current = loadKey;

    let cancelled = false;
    if (showLoading && contentView === "fileStatus") {
      setStatusFilesLoading(true);
      setStatusFilesError(null);
    }

    void (async () => {
      try {
        const list = await api.listCommitFiles(
          status.repositoryId,
          UNCOMMITTED_COMMIT_ID,
        );
        if (!cancelled) {
          setHasUncommittedFiles(list.length > 0);
          setStatusFiles(list);
          setStatusFilesLoading(false);
          setWorkingTreeReady(true);
        }
      } catch (e) {
        if (!cancelled) {
          setHasUncommittedFiles(false);
          setStatusFiles([]);
          setStatusFilesError(formatError(e));
          setStatusFilesLoading(false);
          setWorkingTreeReady(true);
        }
      }
    })();

    return () => {
      cancelled = true;
    };
  }, [
    status?.available,
    status?.repositoryId,
    status?.lastFetchSummary,
    status?.workingTree?.modified,
    status?.workingTree?.added,
    status?.workingTree?.deleted,
    status?.workingTree?.untracked,
    status?.workingTree?.renamed,
    status?.workingTree?.conflicted,
    contentView,
    viewGeneration,
    worktreeGeneration,
  ]);

  const graphCommits = useMemo(
    () => withUncommittedPseudoCommit(commits, hasUncommittedFiles),
    [commits, hasUncommittedFiles],
  );
  const revisionCompare = useMemo(
    () => orderCompareEnds(selectedCommits, graphCommits),
    [selectedCommits, graphCommits],
  );
  const detailCommit = revisionCompare
    ? compareCommitInfo(revisionCompare)
    : selectedCommit;

  // Restore persisted commit selection after history + working tree are ready.
  useEffect(() => {
    if (!status?.available || loading || !workingTreeReady) return;
    if (pendingRestoreRepoRef.current !== status.repositoryId) return;

    pendingRestoreRepoRef.current = null;
    const savedId = loadSelectedCommit(status.repositoryId);

    if (savedId === UNCOMMITTED_COMMIT_ID) {
      const uncommitted = graphCommits.find(isUncommittedCommit);
      if (uncommitted) {
        setSelectedCommits([uncommitted]);
        return;
      }
    } else if (savedId) {
      const found = graphCommits.find(
        (c) => c.id === savedId || c.id.startsWith(savedId),
      );
      if (found) {
        setSelectedCommits([found]);
        return;
      }
      setSelectedCommits([
        {
          id: savedId,
          shortId: savedId.slice(0, 7),
          parents: [],
          subject: savedId.slice(0, 7),
          body: "",
          authorName: "",
          authorEmail: "",
          authoredAt: "",
          refs: [],
        },
      ]);
      return;
    }

    if (contentView === "history") {
      const uncommitted = graphCommits.find(isUncommittedCommit);
      if (uncommitted) {
        setSelectedCommits([uncommitted]);
        persistSelectedCommit(status.repositoryId, uncommitted.id);
      }
    }
  }, [
    status?.available,
    status?.repositoryId,
    loading,
    workingTreeReady,
    graphCommits,
    contentView,
  ]);

  // When entering History with nothing selected, prefer Uncommitted changes.
  useEffect(() => {
    if (contentView !== "history") return;
    if (selectedCommit) return;
    if (loading || !workingTreeReady) return;
    if (pendingRestoreRepoRef.current) return;
    const uncommitted = graphCommits.find(isUncommittedCommit);
    if (!uncommitted) return;
    selectCommit(uncommitted);
  }, [
    contentView,
    selectedCommit,
    loading,
    workingTreeReady,
    graphCommits,
    selectCommit,
  ]);

  useEffect(() => {
    // Only auto-clear the synthetic uncommitted row when it disappears from the graph.
    // Real commits (e.g. parent links outside the loaded page) may stay selected.
    if (!selectedCommits.some(isUncommittedCommit)) return;
    if (graphCommits.some(isUncommittedCommit)) return;
    const next = selectedCommits.filter((commit) => !isUncommittedCommit(commit));
    setSelectedCommits(next);
    if (next.length === 0) {
      setFiles([]);
      setFilesError(null);
      if (status?.repositoryId) {
        persistSelectedCommit(status.repositoryId, null);
      }
    }
  }, [graphCommits, selectedCommits, status?.repositoryId]);

  const commitFilesLoadKeyRef = useRef<string | null>(null);

  useEffect(() => {
    if (!status?.available || !selectedCommit) {
      commitFilesLoadKeyRef.current = null;
      setFiles([]);
      setFilesError(null);
      setFilesLoading(false);
      return;
    }

    const loadKey = revisionCompare
      ? `${status.repositoryId}:compare:${revisionCompare.from.id}:${revisionCompare.to.id}`
      : `${status.repositoryId}:${selectedCommit.id}`;
    const showLoading = commitFilesLoadKeyRef.current !== loadKey;
    commitFilesLoadKeyRef.current = loadKey;

    let cancelled = false;
    if (showLoading) {
      setFilesLoading(true);
      setFilesError(null);
    }

    void (async () => {
      try {
        const list = revisionCompare
          ? await api.listRevisionFiles(
              status.repositoryId,
              revisionCompare.from.id,
              revisionCompare.to.id,
            )
          : await api.listCommitFiles(
              status.repositoryId,
              selectedCommit.id,
            );
        if (!cancelled) {
          setFiles(list);
          setFilesLoading(false);
        }
      } catch (e) {
        if (!cancelled) {
          setFiles([]);
          setFilesError(formatError(e));
          setFilesLoading(false);
        }
      }
    })();

    return () => {
      cancelled = true;
    };
  }, [
    status?.available,
    status?.repositoryId,
    selectedCommit?.id,
    revisionCompare?.from.id,
    revisionCompare?.to.id,
    // Quiet-refresh uncommitted files when porcelain counts change (no loading flash).
    status?.workingTree?.modified,
    status?.workingTree?.added,
    status?.workingTree?.deleted,
    status?.workingTree?.untracked,
    status?.workingTree?.renamed,
    status?.workingTree?.conflicted,
    selectedCommits.some(isUncommittedCommit) ? worktreeGeneration : 0,
  ]);

  const onSplitDrag = useCallback((deltaY: number) => {
    const container = splitRef.current?.clientHeight ?? 0;
    setDetailHeight((prev) =>
      clampDetailPaneHeight(prev - deltaY, container),
    );
  }, []);

  const onSplitDragEnd = useCallback(() => {
    persistDetailPaneHeight(workspaceId, detailHeightRef.current);
  }, [workspaceId]);

  const refreshWorkingTree = useCallback(async () => {
    if (!status?.available) return;
    try {
      const list = await api.listCommitFiles(
        status.repositoryId,
        UNCOMMITTED_COMMIT_ID,
      );
      setHasUncommittedFiles(list.length > 0);
      setStatusFiles(list);
      if (selectedCommit?.id === UNCOMMITTED_COMMIT_ID) {
        setFiles(list);
      }
    } catch {
      /* parent status refresh will recover */
    }
    onWorkingTreeChanged?.();
  }, [
    status?.available,
    status?.repositoryId,
    selectedCommit?.id,
    onWorkingTreeChanged,
  ]);

  const refreshAfterCommit = useCallback(async () => {
    if (!status?.available) return;
    persistSelectedCommit(status.repositoryId, null);
    pendingRestoreRepoRef.current = status.repositoryId;
    setWorkingTreeReady(false);
    await loadInitial(status.repositoryId);
    setSelectedCommits([]);
    setFiles([]);
    await refreshWorkingTree();
    setWorkingTreeReady(true);
    onRefreshViews?.();
  }, [
    status?.available,
    status?.repositoryId,
    loadInitial,
    refreshWorkingTree,
    onRefreshViews,
  ]);

  const refreshAfterRefChange = useCallback(async () => {
    if (!status?.available) return;
    pendingRestoreRepoRef.current = status.repositoryId;
    setWorkingTreeReady(false);
    await loadInitial(status.repositoryId);
    await refreshWorkingTree();
    setWorkingTreeReady(true);
  }, [status?.available, status?.repositoryId, loadInitial, refreshWorkingTree]);

  const handleCommitAction = useCallback(
    (action: CommitContextAction, commit: CommitInfo) => {
      if (!status?.available || isUncommittedCommit(commit) || actionBusy) return;
      if (action === "checkout") {
        void (async () => {
          setActionBusy(true);
          setError(null);
          try {
            await api.checkoutRepositoryRevision(status.repositoryId, commit.id);
            await refreshAfterRefChange();
          } catch (e) {
            setError(formatActionError(e));
          } finally {
            setActionBusy(false);
          }
        })();
        return;
      }
      setPrompt({ kind: action, commit });
    },
    [status?.available, status?.repositoryId, actionBusy, refreshAfterRefChange],
  );

  const handlePromptSubmit = useCallback(
    (name: string) => {
      if (!status?.available || !prompt || actionBusy) return;
      const { kind, commit } = prompt;
      setPrompt(null);
      void (async () => {
        setActionBusy(true);
        setError(null);
        try {
          if (kind === "branch") {
            await api.createRepositoryBranch(
              status.repositoryId,
              name,
              commit.id,
            );
          } else {
            await api.createRepositoryTag(status.repositoryId, name, commit.id);
          }
          await refreshAfterRefChange();
        } catch (e) {
          setError(formatActionError(e));
        } finally {
          setActionBusy(false);
        }
      })();
    },
    [status?.available, status?.repositoryId, prompt, actionBusy, refreshAfterRefChange],
  );

  const selectCommitById = useCallback(
    (commitId: string) => {
      const found = graphCommits.find(
        (c) => c.id === commitId || c.id.startsWith(commitId),
      );
      if (found) {
        selectCommit(found);
        return;
      }
      // Parent may be outside the loaded page — still open it by id.
      selectCommit({
        id: commitId,
        shortId: commitId.slice(0, 7),
        parents: [],
        subject: commitId.slice(0, 7),
        body: "",
        authorName: "",
        authorEmail: "",
        authoredAt: "",
        refs: [],
      });
    },
    [graphCommits, selectCommit],
  );

  if (!status) {
    return (
      <main className="flex flex-1 items-center justify-center p-8 text-ink-muted">
        Select a repository to inspect its status.
      </main>
    );
  }

  if (!status.available) {
    return (
      <main className="flex min-h-0 flex-1 flex-col overflow-hidden p-4">
        <div className="rounded-md border border-danger/40 bg-danger/10 px-3 py-2 text-sm text-danger">
          {status.lastError ?? "Repository is unavailable on disk."}
        </div>
        <p className="mt-3 text-sm text-ink-muted">Commit history unavailable.</p>
      </main>
    );
  }

  if (contentView === "fileStatus") {
    return (
      <main className="flex min-h-0 flex-1 flex-col overflow-hidden">
        <CommitFilesPane
          workspaceId={workspaceId}
          repositoryId={status.repositoryId}
          commit={UNCOMMITTED_COMMIT}
          files={statusFiles}
          loading={statusFilesLoading}
          error={statusFilesError}
          contentGeneration={worktreeGeneration}
          commitComposerRequest={commitComposerRequest}
          onCommitComposerFocused={onCommitComposerFocused}
          pushTargetLabel={pushTargetLabel(status)}
          onWorkingTreeChanged={() => void refreshWorkingTree()}
          onCommitted={() => void refreshAfterCommit()}
          onOpenAiSettings={onOpenAiSettings}
        />
      </main>
    );
  }

  if (contentView === "search") {
    return (
      <main className="flex min-h-0 flex-1 flex-col items-center justify-center gap-2 p-8 text-center">
        <p className="text-sm font-medium text-ink">Search</p>
        <p className="max-w-sm text-sm text-ink-muted">
          Commit and file search will appear here.
        </p>
      </main>
    );
  }

  return (
    <main className="flex min-h-0 flex-1 flex-col overflow-hidden">
      <div ref={splitRef} className="flex min-h-0 flex-1 flex-col overflow-hidden">
        <div className="flex min-h-0 min-w-0 flex-1 flex-col overflow-hidden">
          <CommitGraph
            workspaceId={workspaceId}
            commits={graphCommits}
            branches={branches}
            selectedCommitId={selectedCommit?.id ?? null}
            selectedCommitIds={selectedCommits.map((commit) => commit.id)}
            loading={loading}
            loadingMore={loadingMore}
            hasMore={hasMore}
            error={error}
            actionBusy={actionBusy}
            onLoadMore={loadMore}
            onSelectCommit={selectCommit}
            onCommitAction={handleCommitAction}
          />
        </div>
        <VerticalSplitHandle onDrag={onSplitDrag} onDragEnd={onSplitDragEnd} />
        <div
          className="shrink-0 overflow-hidden border-t border-border"
          style={{ height: fittedDetailHeight }}
        >
          <CommitFilesPane
            workspaceId={workspaceId}
            repositoryId={status.repositoryId}
            commit={detailCommit}
            compare={revisionCompare}
            files={files}
            loading={filesLoading}
            error={filesError}
            contentGeneration={
              selectedCommits.some(isUncommittedCommit) ? worktreeGeneration : 0
            }
            pushTargetLabel={pushTargetLabel(status)}
            onWorkingTreeChanged={() => void refreshWorkingTree()}
            onCommitted={() => void refreshAfterCommit()}
            onSelectCommitId={selectCommitById}
            onOpenAiSettings={onOpenAiSettings}
          />
        </div>
      </div>
      {prompt && (
        <PromptModal
          title={prompt.kind === "branch" ? "Create Branch" : "Create Tag"}
          label={
            prompt.kind === "branch"
              ? `Branch name at ${prompt.commit.shortId}`
              : `Tag name at ${prompt.commit.shortId}`
          }
          confirmLabel="Create"
          onSubmit={handlePromptSubmit}
          onCancel={() => setPrompt(null)}
        />
      )}
    </main>
  );
}

/** Label for SourceTree-style "Push changes immediately to …". */
function pushTargetLabel(status: RepoStatus): string | null {
  if (status.detachedHead || !status.currentBranch) return null;
  const remote = status.remotes[0]?.name ?? "origin";
  return `${remote}/${status.currentBranch}`;
}

function formatActionError(e: unknown): string {
  if (typeof e === "string") return e;
  if (e && typeof e === "object" && "message" in e) {
    return String((e as { message: unknown }).message);
  }
  return "Unexpected error";
}
