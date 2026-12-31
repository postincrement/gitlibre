import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { TopNav } from "./components/TopNav";
import { RepoSidebar } from "./components/RepoSidebar";
import { RepoDetail } from "./components/RepoDetail";
import { ConfirmModal, ProgressDialog } from "./components/Modal";
import { AccountsPanel, AddAccountForm } from "./components/AccountsPanel";
import { RepoAccountDialog } from "./components/RepoAccountDialog";
import { SettingsPanel, type SettingsTab } from "./components/SettingsPanel";
import { StashDialog } from "./components/StashDialog";
import {
  loadSidebarWidth,
  SidebarResizeHandle,
} from "./components/SidebarResizeHandle";
import { WorkspaceOpenModal } from "./components/WorkspaceOpenModal";
import * as api from "./lib/api";
import { formatError } from "./lib/formatError";
import { repositoryCanSync } from "./lib/remoteAccount";
import {
  onMenuAccounts,
  onMenuNewWorkspace,
  onMenuOpenWorkspace,
  onMenuSettings,
  onMenuZoomIn,
  onMenuZoomOut,
  onMenuZoomReset,
  onRepoChanged,
  onRepoFetchFinished,
  onRepoFetchProgress,
  onWorkspaceFetchFinished,
} from "./lib/events";
import {
  loadContentView,
  persistContentView,
  type ContentViewMode,
} from "./lib/contentView";
import {
  loadSelectedRepository,
  persistSelectedRepository,
} from "./lib/workspaceSelection";
import {
  restoreWorkspaceWindowGeometry,
  saveWorkspaceWindowGeometry,
} from "./lib/workspaceWindowState";
import { resetUiZoom, zoomIn, zoomOut } from "./lib/uiZoom";
import type {
  AccountId,
  AppSnapshot,
  BranchInfo,
  DetectedAccount,
  RepositoryId,
  RepoStatus,
  WorkspaceId,
} from "./types/models";

function emptySnapshot(): AppSnapshot {
  return { workspaces: [], activeWorkspaceId: null, repositories: [], accounts: [] };
}

function readStartupIntent(): "open" | "create" {
  const fromQuery = new URLSearchParams(window.location.search).get("intent");
  if (fromQuery === "create") return "create";
  if (fromQuery === "open") return "open";
  try {
    const label = getCurrentWindow().label;
    if (label.includes("-create-")) return "create";
  } catch {
    // Browser preview has no Tauri window.
  }
  return "open";
}

export default function App() {
  const [snapshot, setSnapshot] = useState<AppSnapshot>(emptySnapshot);
  /** Workspace bound to this window (one workspace per window). */
  const [windowWorkspaceId, setWindowWorkspaceId] = useState<WorkspaceId | null>(null);
  const [statuses, setStatuses] = useState<RepoStatus[]>([]);
  const [selectedId, setSelectedId] = useState<RepositoryId | null>(null);
  const [branches, setBranches] = useState<BranchInfo[]>([]);
  const [sidebarWidth, setSidebarWidth] = useState(256);
  const [contentView, setContentView] = useState<ContentViewMode>("history");
  const [busy, setBusy] = useState(false);
  const [remoteOp, setRemoteOp] = useState<{
    title: string;
    message: string;
  } | null>(null);
  /** Bumped to reload the open history or file view. */
  const [viewGeneration, setViewGeneration] = useState(0);
  /** Bumped when the watched repository's work tree or index changes. */
  const [worktreeGeneration, setWorktreeGeneration] = useState(0);
  /** Bumped when the toolbar Commit button should expand and focus the commit pane. */
  const [commitComposerRequest, setCommitComposerRequest] = useState(0);
  const [showStash, setShowStash] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [loadState, setLoadState] = useState<"loading" | "ready" | "error">("loading");
  const [showSplash, setShowSplash] = useState(true);
  const [splashMode, setSplashMode] = useState<"home" | "create">(
    readStartupIntent() === "create" ? "create" : "home",
  );
  const [splashKey, setSplashKey] = useState(0);
  const [pendingRemoveId, setPendingRemoveId] = useState<RepositoryId | null>(null);
  /** Global accounts manager (menu bar). */
  const [showAccounts, setShowAccounts] = useState(false);
  const [showSettings, setShowSettings] = useState(false);
  const [settingsTab, setSettingsTab] = useState<SettingsTab>("ui");
  /** Repository whose per-repo account dialog is open (context menu). */
  const [accountsRepoId, setAccountsRepoId] = useState<RepositoryId | null>(null);
  const [detection, setDetection] = useState<DetectedAccount | null>(null);
  const [detectionRepoId, setDetectionRepoId] = useState<RepositoryId | null>(null);
  const [showCreateFromDetection, setShowCreateFromDetection] = useState(false);
  const detectedForRepos = useRef(new Set<RepositoryId>());
  const windowWorkspaceIdRef = useRef<WorkspaceId | null>(null);
  const selectedIdRef = useRef<RepositoryId | null>(null);
  const statusesRef = useRef<RepoStatus[]>([]);
  const checkoutLock = useRef(false);
  const mergeLock = useRef(false);
  const [pendingMerge, setPendingMerge] = useState<{
    repositoryId: RepositoryId;
    branch: string;
    into: string;
  } | null>(null);
  statusesRef.current = statuses;

  useEffect(() => {
    windowWorkspaceIdRef.current = windowWorkspaceId;
  }, [windowWorkspaceId]);

  useEffect(() => {
    selectedIdRef.current = selectedId;
  }, [selectedId]);

  const windowWorkspace = useMemo(
    () => snapshot.workspaces.find((w) => w.id === windowWorkspaceId) ?? null,
    [snapshot.workspaces, windowWorkspaceId],
  );

  const refreshBranches = useCallback(
    async (repositoryId: RepositoryId | null, remotes?: RepoStatus["remotes"]) => {
      if (!repositoryId) {
        setBranches([]);
        return;
      }
      const remoteName =
        remotes?.find((r) => r.name === "origin")?.name ?? remotes?.[0]?.name ?? null;
      try {
        const list = await api.listRepositoryBranches(repositoryId, remoteName);
        setBranches(list);
      } catch {
        setBranches([]);
      }
    },
    [],
  );

  const selectRepository = useCallback(
    (workspaceId: WorkspaceId, repositoryId: RepositoryId | null) => {
      setSelectedId(repositoryId);
      persistSelectedRepository(workspaceId, repositoryId);
    },
    [],
  );

  const refreshStatuses = useCallback(
    async (workspaceId: WorkspaceId) => {
      try {
        const list = await api.listWorkspaceStatuses(workspaceId);
        setStatuses(list);
        setSelectedId((prev) => {
          const inList = (id: RepositoryId | null | undefined) =>
            Boolean(id && list.some((s) => s.repositoryId === id));
          const saved = loadSelectedRepository(workspaceId);
          // Prefer the workspace's saved selection so reopen restores it.
          const next = inList(saved)
            ? saved
            : inList(prev)
              ? prev
              : (list[0]?.repositoryId ?? null);
          persistSelectedRepository(workspaceId, next);
          const remotes = list.find((s) => s.repositoryId === next)?.remotes;
          void refreshBranches(next, remotes);
          return next;
        });
      } catch (e) {
        setError(formatError(e));
      }
    },
    [refreshBranches],
  );

  useEffect(() => {
    const remotes = statuses.find((s) => s.repositoryId === selectedId)?.remotes;
    void refreshBranches(selectedId, remotes);
    // Only when the selected repository changes; status refreshes call refreshBranches themselves.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [selectedId, refreshBranches]);

  const refreshSnapshot = useCallback(async () => {
    const snap = await api.getSnapshot();
    setSnapshot(snap);
    return snap;
  }, []);

  const bindWorkspace = useCallback(
    async (id: WorkspaceId) => {
      await api.setActiveWorkspace(id);
      await refreshSnapshot();
      setWindowWorkspaceId(id);
      setSidebarWidth(loadSidebarWidth(id));
      setContentView(loadContentView(id));
      setShowSplash(false);
      await restoreWorkspaceWindowGeometry(id);
      await refreshStatuses(id);
    },
    [refreshSnapshot, refreshStatuses],
  );

  const handleContentViewChange = useCallback(
    (mode: ContentViewMode) => {
      setContentView(mode);
      if (windowWorkspaceIdRef.current) {
        persistContentView(windowWorkspaceIdRef.current, mode);
      }
    },
    [],
  );

  const handleCommitComposerFocused = useCallback(() => {
    setCommitComposerRequest(0);
  }, []);

  // Persist window size / position for the bound workspace.
  useEffect(() => {
    if (!windowWorkspaceId) return;
    let cancelled = false;
    let debounce: ReturnType<typeof setTimeout> | null = null;
    const unlisteners: Array<() => void> = [];

    const scheduleSave = () => {
      if (debounce) clearTimeout(debounce);
      debounce = setTimeout(() => {
        if (cancelled || !windowWorkspaceIdRef.current) return;
        void saveWorkspaceWindowGeometry(windowWorkspaceIdRef.current);
      }, 200);
    };

    void (async () => {
      try {
        const win = getCurrentWindow();
        unlisteners.push(await win.onResized(() => scheduleSave()));
        unlisteners.push(await win.onMoved(() => scheduleSave()));
        // Capture initial geometry once the workspace is bound.
        scheduleSave();
      } catch {
        // Browser preview has no Tauri window events.
      }
    })();

    return () => {
      cancelled = true;
      if (debounce) clearTimeout(debounce);
      for (const off of unlisteners) off();
    };
  }, [windowWorkspaceId]);

  useEffect(() => {
    void (async () => {
      try {
        await refreshSnapshot();
        setLoadState("ready");
      } catch (e) {
        setLoadState("error");
        setError(formatError(e));
      }
    })();
  }, [refreshSnapshot]);

  // When opening a repo with no assigned account, extract hints from remotes/config.
  useEffect(() => {
    if (!selectedId || loadState !== "ready" || !windowWorkspaceId) return;
    const repo = snapshot.repositories.find((r) => r.id === selectedId);
    if (!repo || repo.accountId) return;
    if (detectedForRepos.current.has(selectedId)) return;
    detectedForRepos.current.add(selectedId);

    let cancelled = false;
    void (async () => {
      try {
        const detected = await api.detectRepositoryAccount(selectedId);
        if (cancelled) return;
        if (detected.matchedAccountId) {
          await refreshSnapshot();
          setDetection(null);
          setDetectionRepoId(null);
          return;
        }
        if (
          detected.primaryRemoteUrl ||
          detected.suggestedUsername ||
          detected.commitName ||
          detected.commitEmail
        ) {
          setDetection(detected);
          setDetectionRepoId(selectedId);
        }
      } catch {
        // Detection is best-effort; ignore failures while browsing.
      }
    })();

    return () => {
      cancelled = true;
    };
  }, [selectedId, loadState, snapshot.repositories, windowWorkspaceId, refreshSnapshot]);

  useEffect(() => {
    let cancelled = false;
    const unlisteners: Array<() => void> = [];

    async function bind() {
      unlisteners.push(
        await onRepoFetchProgress((event) => {
          if (cancelled) return;
          setStatuses((prev) =>
            prev.map((s) =>
              s.repositoryId === event.repositoryId
                ? { ...s, isFetching: true }
                : s,
            ),
          );
          const detail = event.message.trim();
          if (!detail) return;
          const name = statusesRef.current.find(
            (s) => s.repositoryId === event.repositoryId,
          )?.displayName;
          setRemoteOp((current) =>
            current
              ? { ...current, message: name ? `${name}: ${detail}` : detail }
              : current,
          );
        }),
      );
      unlisteners.push(
        await onRepoFetchFinished((event) => {
          if (cancelled) return;
          setStatuses((prev) =>
            prev.map((s) =>
              s.repositoryId === event.repositoryId
                ? {
                    ...s,
                    isFetching: false,
                    lastFetchSummary: event.summary,
                    lastError: event.error?.message ?? null,
                  }
                : s,
            ),
          );
          void api.getRepositoryStatus(event.repositoryId).then((fresh) => {
            if (cancelled) return;
            setStatuses((prev) =>
              prev.map((s) => (s.repositoryId === fresh.repositoryId ? fresh : s)),
            );
            if (fresh.repositoryId === selectedIdRef.current) {
              setViewGeneration((n) => n + 1);
              void refreshBranches(fresh.repositoryId, fresh.remotes);
            }
          });
        }),
      );
      unlisteners.push(
        await onRepoChanged((event) => {
          if (cancelled) return;
          if (event.repositoryId !== selectedIdRef.current) return;
          const workspaceId = windowWorkspaceIdRef.current;
          if (!workspaceId) return;
          void refreshStatuses(workspaceId);
          setWorktreeGeneration((n) => n + 1);
          if (event.refsChanged) {
            setViewGeneration((n) => n + 1);
          }
        }),
      );
      unlisteners.push(
        await onWorkspaceFetchFinished(() => {
          if (cancelled) return;
          setBusy(false);
          setRemoteOp(null);
          const id = windowWorkspaceIdRef.current;
          if (id) {
            void refreshStatuses(id);
            if (selectedIdRef.current) void refreshBranches(selectedIdRef.current);
          }
        }),
      );
      unlisteners.push(
        await onMenuOpenWorkspace(() => {
          if (cancelled) return;
          if (windowWorkspaceIdRef.current) {
            void api.openWorkspaceWindow("open");
            return;
          }
          setSplashMode("home");
          setSplashKey((k) => k + 1);
          setShowSplash(true);
        }),
      );
      unlisteners.push(
        await onMenuNewWorkspace(() => {
          if (cancelled) return;
          if (windowWorkspaceIdRef.current) {
            void api.openWorkspaceWindow("create");
            return;
          }
          setSplashMode("create");
          setSplashKey((k) => k + 1);
          setShowSplash(true);
        }),
      );
      unlisteners.push(
        await onMenuAccounts(() => {
          if (cancelled) return;
          setShowAccounts(true);
        }),
      );
      unlisteners.push(
        await onMenuSettings(() => {
          if (cancelled) return;
          setSettingsTab("ui");
          setShowSettings(true);
        }),
      );
      unlisteners.push(
        await onMenuZoomIn(() => {
          if (cancelled) return;
          zoomIn();
        }),
      );
      unlisteners.push(
        await onMenuZoomOut(() => {
          if (cancelled) return;
          zoomOut();
        }),
      );
      unlisteners.push(
        await onMenuZoomReset(() => {
          if (cancelled) return;
          resetUiZoom();
        }),
      );
    }

    void bind();
    return () => {
      cancelled = true;
      for (const off of unlisteners) off();
    };
  }, [refreshStatuses, refreshBranches]);

  useEffect(() => {
    if (!windowWorkspaceId || !selectedId) {
      void api.unwatchRepository(null).catch(() => {});
      return;
    }
    const id = selectedId;
    let cancelled = false;
    void api.watchRepository(id).catch((e) => {
      if (!cancelled) setError(formatError(e));
    });
    return () => {
      cancelled = true;
      void api.unwatchRepository(id).catch(() => {});
    };
  }, [windowWorkspaceId, selectedId]);

  // File watching can miss edits while the window is in the background.
  // Tauri reports focus even when the webview visibility event does not fire.
  useEffect(() => {
    if (!windowWorkspaceId) return;
    let cancelled = false;
    let unlisten: (() => void) | undefined;

    const refreshOnFocus = () => {
      if (cancelled) return;
      const workspaceId = windowWorkspaceIdRef.current;
      if (!workspaceId) return;
      void refreshStatuses(workspaceId);
      setWorktreeGeneration((n) => n + 1);
      setViewGeneration((n) => n + 1);
      if (selectedIdRef.current) {
        void refreshBranches(selectedIdRef.current);
      }
    };

    void getCurrentWindow()
      .onFocusChanged(({ payload: focused }) => {
        if (focused) refreshOnFocus();
      })
      .then((off) => {
        if (cancelled) off();
        else unlisten = off;
      })
      .catch(() => {
        // Browser preview has no native window focus events.
      });

    return () => {
      cancelled = true;
      unlisten?.();
    };
  }, [windowWorkspaceId, refreshStatuses, refreshBranches]);

  const selected = useMemo(
    () => statuses.find((s) => s.repositoryId === selectedId) ?? null,
    [statuses, selectedId],
  );

  useEffect(() => {
    if (!windowWorkspace) return;
    const title = selected
      ? `${windowWorkspace.name} / ${selected.displayName}`
      : windowWorkspace.name;
    void getCurrentWindow()
      .setTitle(title)
      .catch(() => {
        // Title updates are best-effort (e.g. browser-only preview).
      });
  }, [windowWorkspace, selected]);

  async function handleRenameWorkspace(name: string) {
    if (!windowWorkspaceId) return;
    setError(null);
    try {
      const snap = await api.renameWorkspace(windowWorkspaceId, name);
      setSnapshot(snap);
    } catch (e) {
      setError(formatError(e));
      throw e;
    }
  }

  async function handleCreateWorkspace(name: string) {
    setError(null);
    try {
      const workspace = await api.createWorkspace(name);
      await bindWorkspace(workspace.id);
    } catch (e) {
      setError(formatError(e));
      throw e;
    }
  }

  async function handleOpenWorkspace(id: WorkspaceId) {
    try {
      setError(null);
      await bindWorkspace(id);
    } catch (e) {
      setError(formatError(e));
      throw e;
    }
  }

  async function handleAddRepository() {
    if (!windowWorkspaceId) return;
    try {
      setError(null);
      const path = await api.pickDirectory();
      if (!path) return;
      const result = await api.addRepository(windowWorkspaceId, path);
      await refreshSnapshot();
      await refreshStatuses(windowWorkspaceId);
      selectRepository(windowWorkspaceId, result.repository.id);
      if (result.detection && !result.autoAssignedAccountId) {
        setDetection(result.detection);
        setDetectionRepoId(result.repository.id);
        setShowCreateFromDetection(false);
      } else {
        setDetection(null);
        setDetectionRepoId(null);
      }
    } catch (e) {
      setError(formatError(e));
    }
  }

  async function handlePopulateFromRemote(
    repoId: RepositoryId,
    remoteName: string,
  ) {
    setError(null);
    setBusy(true);
    try {
      detectedForRepos.current.delete(repoId);
      const detected = await api.detectRepositoryAccount(repoId, remoteName);
      detectedForRepos.current.add(repoId);
      await refreshSnapshot();
      if (windowWorkspaceId) await refreshStatuses(windowWorkspaceId);
      if (detected.matchedAccountId) {
        setDetection(null);
        setDetectionRepoId(null);
        return;
      }
      setDetection(detected);
      setDetectionRepoId(repoId);
      setShowCreateFromDetection(true);
    } catch (e) {
      setError(formatError(e));
      throw e;
    } finally {
      setBusy(false);
    }
  }

  async function handleRemoveRepository() {
    if (!pendingRemoveId || !windowWorkspaceId) return;
    try {
      setError(null);
      const id = pendingRemoveId;
      setPendingRemoveId(null);
      const snap = await api.removeRepository(windowWorkspaceId, id);
      setSnapshot(snap);
      await refreshStatuses(windowWorkspaceId);
    } catch (e) {
      setError(formatError(e));
    }
  }

  async function handlePullOne() {
    if (!selectedId) return;
    const name = selected?.displayName ?? "repository";
    try {
      setError(null);
      setBusy(true);
      setRemoteOp({ title: "Pull", message: `Pulling ${name}…` });
      const result = await api.pullRepository(selectedId);
      if (result.hasConflicts) {
        const preview = result.conflictedPaths.slice(0, 5).join(", ");
        const more =
          result.conflictedPaths.length > 5
            ? ` (+${result.conflictedPaths.length - 5} more)`
            : "";
        setError(
          `Pull finished with conflicts${preview ? `: ${preview}${more}` : "."} Resolve them before continuing.`,
        );
      } else if (!result.success) {
        setError(result.error?.message ?? result.summary);
      }
    } catch (e) {
      setError(formatError(e));
    } finally {
      setBusy(false);
      setRemoteOp(null);
    }
  }

  async function handlePushOne() {
    if (!selectedId) return;
    const name = selected?.displayName ?? "repository";
    try {
      setError(null);
      setBusy(true);
      setRemoteOp({ title: "Push", message: `Pushing ${name}…` });
      await api.pushRepository(selectedId);
      setViewGeneration((n) => n + 1);
      if (windowWorkspaceId) await refreshStatuses(windowWorkspaceId);
    } catch (e) {
      setError(formatError(e));
    } finally {
      setBusy(false);
      setRemoteOp(null);
    }
  }

  async function handleFetchOne() {
    if (!selectedId) return;
    const name = selected?.displayName ?? "repository";
    try {
      setError(null);
      setBusy(true);
      setRemoteOp({ title: "Fetch", message: `Fetching ${name}…` });
      await api.fetchRepository(selectedId);
    } catch (e) {
      setError(formatError(e));
    } finally {
      setBusy(false);
      setRemoteOp(null);
    }
  }

  async function handleRefreshView() {
    if (!selectedId) return;
    setError(null);
    setViewGeneration((n) => n + 1);
    if (windowWorkspaceId) await refreshStatuses(windowWorkspaceId);
  }

  async function handleFetchAll() {
    if (!windowWorkspaceId) return;
    try {
      setError(null);
      setBusy(true);
      setRemoteOp({ title: "Fetch all", message: "Fetching repositories…" });
      await api.fetchWorkspace(windowWorkspaceId);
    } catch (e) {
      setError(formatError(e));
    } finally {
      setBusy(false);
      setRemoteOp(null);
    }
  }

  function requestMergeBranch(repoId: RepositoryId, branchName: string) {
    const repo = statuses.find((status) => status.repositoryId === repoId);
    if (!repo?.currentBranch || repo.detachedHead || repo.currentBranch === branchName) {
      return;
    }
    setPendingMerge({
      repositoryId: repoId,
      branch: branchName,
      into: repo.currentBranch,
    });
  }

  async function handleMergeConfirm() {
    const pending = pendingMerge;
    if (!pending || busy || mergeLock.current) return;
    mergeLock.current = true;
    setPendingMerge(null);
    try {
      setError(null);
      setBusy(true);
      setRemoteOp({
        title: "Merge",
        message: `Merging ${pending.branch} into ${pending.into}…`,
      });
      const result = await api.mergeBranch(pending.repositoryId, pending.branch);
      setViewGeneration((n) => n + 1);
      if (windowWorkspaceId) await refreshStatuses(windowWorkspaceId);
      await refreshBranches(pending.repositoryId);
      if (result.hasConflicts) {
        const preview = result.conflictedPaths.slice(0, 5).join(", ");
        const more =
          result.conflictedPaths.length > 5
            ? ` (+${result.conflictedPaths.length - 5} more)`
            : "";
        setError(
          `Merge finished with conflicts${preview ? `: ${preview}${more}` : ""}. Resolve them, then commit.`,
        );
        handleContentViewChange("fileStatus");
      }
    } catch (e) {
      setError(formatError(e));
    } finally {
      mergeLock.current = false;
      setBusy(false);
      setRemoteOp(null);
    }
  }

  async function handleCheckoutBranch(repoId: RepositoryId, branchName: string) {
    if (busy || checkoutLock.current) return;
    checkoutLock.current = true;
    try {
      setError(null);
      setBusy(true);
      setRemoteOp({ title: "Checkout", message: `Checking out ${branchName}…` });
      await api.checkoutRepositoryRevision(repoId, branchName);
      if (windowWorkspaceId) await refreshStatuses(windowWorkspaceId);
    } catch (e) {
      setError(formatError(e));
    } finally {
      checkoutLock.current = false;
      setBusy(false);
      setRemoteOp(null);
    }
  }

  async function handleSetRemoteAccount(
    repoId: RepositoryId,
    remote: string,
    accountId: AccountId | null,
  ) {
    try {
      setError(null);
      await api.setRemoteAccount(repoId, remote, accountId);
      await refreshSnapshot();
      if (windowWorkspaceId) await refreshStatuses(windowWorkspaceId);
    } catch (e) {
      setError(formatError(e));
    }
  }

  async function handleAssignAccount(
    repoId: RepositoryId,
    accountId: AccountId | null,
  ) {
    try {
      setError(null);
      await api.setRepositoryAccount(repoId, accountId);
      await refreshSnapshot();
      if (windowWorkspaceId) await refreshStatuses(windowWorkspaceId);
      if (accountId) {
        setDetection(null);
        setDetectionRepoId(null);
      }
    } catch (e) {
      setError(formatError(e));
    }
  }

  const accountsRepoContext = useMemo(() => {
    if (!accountsRepoId) return null;
    const fromStatus = statuses.find((s) => s.repositoryId === accountsRepoId);
    if (fromStatus) {
      return {
        id: fromStatus.repositoryId,
        displayName: fromStatus.displayName,
        accountId: fromStatus.accountId,
      };
    }
    const fromRegistry = snapshot.repositories.find((r) => r.id === accountsRepoId);
    if (fromRegistry) {
      return {
        id: fromRegistry.id,
        displayName: fromRegistry.displayName,
        accountId: fromRegistry.accountId,
      };
    }
    return null;
  }, [accountsRepoId, statuses, snapshot.repositories]);

  if (loadState === "loading") {
    return (
      <div className="flex h-full items-center justify-center text-ink-muted">
        Loading GitLibre…
      </div>
    );
  }

  const accountsDialog = showAccounts ? (
    <AccountsPanel
      accounts={snapshot.accounts}
      onClose={() => setShowAccounts(false)}
      onChanged={async () => {
        await refreshSnapshot();
        if (windowWorkspaceId) await refreshStatuses(windowWorkspaceId);
      }}
    />
  ) : null;

  const settingsDialog = showSettings ? (
    <SettingsPanel
      initialTab={settingsTab}
      onClose={() => setShowSettings(false)}
    />
  ) : null;

  if (showSplash || !windowWorkspaceId) {
    return (
      <>
        <WorkspaceOpenModal
          key={splashKey}
          workspaces={snapshot.workspaces}
          initialSelectedId={snapshot.activeWorkspaceId}
          initialMode={splashMode}
          onOpen={handleOpenWorkspace}
          onCreate={handleCreateWorkspace}
        />
        {accountsDialog}
        {settingsDialog}
      </>
    );
  }

  return (
    <div className="flex h-full flex-col">
      <TopNav
        workspaceName={windowWorkspace?.name ?? null}
        repoName={selected?.displayName ?? null}
        canFetchRepo={Boolean(selected?.available)}
        repoHasAccount={selected ? repositoryCanSync(selected) : false}
        repoFetching={Boolean(selected?.isFetching)}
        busy={busy}
        onRenameWorkspace={handleRenameWorkspace}
        onCommit={() => {
          handleContentViewChange("fileStatus");
          setCommitComposerRequest((n) => n + 1);
        }}
        onPullRepo={handlePullOne}
        onPushRepo={handlePushOne}
        onFetchRepo={handleFetchOne}
        onFetchAll={handleFetchAll}
        onStash={() => setShowStash(true)}
        onRefreshView={handleRefreshView}
      />
      {error && (
        <div className="border-b border-danger/40 bg-danger/10 px-4 py-2 text-sm text-danger">
          {error}
        </div>
      )}
      <div className="flex min-h-0 flex-1">
        <RepoSidebar
          workspaceId={windowWorkspaceId}
          statuses={statuses}
          selectedId={selectedId}
          branches={branches}
          width={sidebarWidth}
          contentView={contentView}
          busy={busy}
          onSelect={(id) => {
            if (windowWorkspaceId) selectRepository(windowWorkspaceId, id);
            else setSelectedId(id);
          }}
          onContentViewChange={handleContentViewChange}
          onAddRepository={handleAddRepository}
          onManageAccounts={(id) => setAccountsRepoId(id)}
          onRemoveRepository={(id) => setPendingRemoveId(id)}
          accounts={snapshot.accounts}
          onSetRemoteAccount={handleSetRemoteAccount}
          onCheckoutBranch={handleCheckoutBranch}
          onMergeBranch={requestMergeBranch}
        />
        <SidebarResizeHandle
          workspaceId={windowWorkspaceId}
          width={sidebarWidth}
          onResize={setSidebarWidth}
        />
        <RepoDetail
          workspaceId={windowWorkspaceId}
          status={selected}
          branches={branches}
          contentView={contentView}
          viewGeneration={viewGeneration}
          worktreeGeneration={worktreeGeneration}
          commitComposerRequest={commitComposerRequest}
          onCommitComposerFocused={handleCommitComposerFocused}
          onRefreshViews={() => setViewGeneration((n) => n + 1)}
          onWorkingTreeChanged={() => {
            if (windowWorkspaceId) void refreshStatuses(windowWorkspaceId);
            if (selectedId) void refreshBranches(selectedId);
          }}
          onOpenAiSettings={() => {
            setSettingsTab("ai");
            setShowSettings(true);
          }}
        />
      </div>
      {accountsRepoContext && (
        <RepoAccountDialog
          repository={accountsRepoContext}
          accounts={snapshot.accounts}
          remotes={
            statuses.find((s) => s.repositoryId === accountsRepoContext.id)
              ?.remotes ?? []
          }
          busy={busy}
          onAssignAccount={(accountId) =>
            handleAssignAccount(accountsRepoContext.id, accountId)
          }
          onPopulateFromRemote={(remoteName) =>
            handlePopulateFromRemote(accountsRepoContext.id, remoteName)
          }
          onClose={() => {
            setAccountsRepoId(null);
            setDetection(null);
            setDetectionRepoId(null);
          }}
        />
      )}
      {accountsDialog}
      {settingsDialog}
      {showCreateFromDetection && detection && (
        <AddAccountForm
          draft={detection}
          title="Create account from repository"
          onCancel={() => setShowCreateFromDetection(false)}
          onCreated={async (account) => {
            setShowCreateFromDetection(false);
            const repoId = detectionRepoId ?? accountsRepoId;
            if (repoId) {
              await api.setRepositoryAccount(repoId, account.id);
            }
            setDetection(null);
            setDetectionRepoId(null);
            await refreshSnapshot();
            if (windowWorkspaceId) await refreshStatuses(windowWorkspaceId);
          }}
        />
      )}
      {showStash && selected && (
        <StashDialog
          repositoryId={selected.repositoryId}
          onClose={() => setShowStash(false)}
          onChanged={() => {
            setViewGeneration((n) => n + 1);
            if (windowWorkspaceId) void refreshStatuses(windowWorkspaceId);
          }}
        />
      )}
      {remoteOp && (
        <ProgressDialog title={remoteOp.title} message={remoteOp.message} />
      )}
      {pendingMerge && (
        <ConfirmModal
          title="Merge branch"
          message={`Merge ${pendingMerge.branch} into ${pendingMerge.into}?`}
          confirmLabel="Merge"
          onCancel={() => setPendingMerge(null)}
          onConfirm={() => void handleMergeConfirm()}
        />
      )}
      {pendingRemoveId && (
        <ConfirmModal
          title="Remove repository"
          message="Remove this repository from the workspace? Files on disk will not be deleted."
          confirmLabel="Remove"
          danger
          onCancel={() => setPendingRemoveId(null)}
          onConfirm={handleRemoveRepository}
        />
      )}
    </div>
  );
}

