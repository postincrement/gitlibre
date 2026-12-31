import { useEffect, useRef, useState } from "react";
import * as api from "../lib/api";
import { formatError } from "../lib/formatError";
import {
  DEFAULT_AI_MODEL,
  loadAiModel,
  persistAiModel,
} from "../lib/aiSettings";
import {
  applyThemePreference,
  loadThemePreference,
  type ThemePreference,
} from "../lib/theme";
import {
  applyMonospaceFilenames,
  applySeparateUntrackedList,
  loadMonospaceFilenames,
  loadSeparateUntrackedList,
} from "../lib/uiSettings";
import {
  applyStatusColors,
  contrastingInk,
  DEFAULT_STATUS_COLORS,
  loadStatusColors,
  resetStatusColors,
  type StatusColorKey,
  type StatusColors,
} from "../lib/statusColors";
import { Modal } from "./Modal";

interface SettingsPanelProps {
  onClose: () => void;
  initialTab?: SettingsTab;
}

export type SettingsTab = "ui" | "colours" | "ai";

const THEME_OPTIONS: { value: ThemePreference; label: string }[] = [
  { value: "light", label: "Light" },
  { value: "dark", label: "Dark" },
  { value: "system", label: "System default" },
];

const STATUS_COLOR_FIELDS: {
  key: StatusColorKey;
  label: string;
  letter: string;
}[] = [
  { key: "modified", label: "Modified", letter: "M" },
  { key: "added", label: "Added", letter: "A" },
  { key: "new", label: "New", letter: "U" },
  { key: "deleted", label: "Deleted", letter: "D" },
  { key: "replaced", label: "Replaced", letter: "R" },
  { key: "repoChanges", label: "Repo changes badge", letter: "3" },
  { key: "branch", label: "Branch badge", letter: "b" },
  { key: "branchDivergence", label: "Ahead / behind", letter: "↑" },
  { key: "tag", label: "Tag badge", letter: "t" },
];

export function SettingsPanel({ onClose, initialTab = "ui" }: SettingsPanelProps) {
  const [tab, setTab] = useState<SettingsTab>(initialTab);
  const [aiModel, setAiModel] = useState(() => loadAiModel());
  const [aiKey, setAiKey] = useState("");
  const [hasAiKey, setHasAiKey] = useState(false);
  const [aiBusy, setAiBusy] = useState(false);
  const [aiError, setAiError] = useState<string | null>(null);
  const [aiSaved, setAiSaved] = useState(false);
  const [aiSigningIn, setAiSigningIn] = useState(false);
  const aiStatusGen = useRef(0);

  async function refreshAiKeyStatus() {
    const gen = ++aiStatusGen.current;
    const present = await api.hasCursorApiKey();
    if (gen === aiStatusGen.current) setHasAiKey(present);
    return present;
  }

  useEffect(() => {
    void refreshAiKeyStatus().catch((err) => {
      setAiError(formatError(err));
    });
  }, []);

  async function saveAiKey() {
    try {
      setAiBusy(true);
      setAiError(null);
      setAiSaved(false);
      await api.setCursorApiKey(aiKey);
      setAiKey("");
      const present = await refreshAiKeyStatus();
      if (!present) {
        throw new Error("GitLibre could not read the Cursor API key after saving it.");
      }
      setAiSaved(true);
    } catch (err) {
      setAiError(formatError(err));
    } finally {
      setAiBusy(false);
    }
  }

  async function clearAiKey() {
    try {
      setAiBusy(true);
      setAiError(null);
      setAiSaved(false);
      await api.clearCursorApiKey();
      await refreshAiKeyStatus();
    } catch (err) {
      setAiError(formatError(err));
    } finally {
      setAiBusy(false);
    }
  }

  async function signInWithCursor() {
    try {
      setAiBusy(true);
      setAiSigningIn(true);
      setAiError(null);
      setAiSaved(false);
      await api.signInWithCursor();
      setAiKey("");
      const present = await refreshAiKeyStatus();
      if (!present) {
        throw new Error("Cursor sign-in finished, but GitLibre could not read the saved key.");
      }
      setAiSaved(true);
    } catch (err) {
      const message = formatError(err);
      if (!/cancelled/i.test(message)) setAiError(message);
    } finally {
      setAiSigningIn(false);
      setAiBusy(false);
    }
  }

  async function cancelCursorSignIn() {
    try {
      await api.cancelCursorSignIn();
    } catch (err) {
      setAiError(formatError(err));
    }
  }
  const [theme, setTheme] = useState<ThemePreference>(() => loadThemePreference());
  const [monospaceFilenames, setMonospaceFilenames] = useState(() =>
    loadMonospaceFilenames(),
  );
  const [separateUntracked, setSeparateUntracked] = useState(() =>
    loadSeparateUntrackedList(),
  );
  const [statusColors, setStatusColors] = useState<StatusColors>(() =>
    loadStatusColors(),
  );

  function selectTheme(next: ThemePreference) {
    setTheme(next);
    applyThemePreference(next);
  }

  function updateStatusColor(key: StatusColorKey, value: string) {
    const next = { ...statusColors, [key]: value };
    setStatusColors(next);
    applyStatusColors(next);
  }

  function handleResetColours() {
    setStatusColors(resetStatusColors());
  }

  return (
    <Modal title="Settings" onClose={onClose}>
      <div className="mb-4 flex gap-1 border-b border-border">
        <TabButton active={tab === "ui"} onClick={() => setTab("ui")}>
          UI features
        </TabButton>
        <TabButton active={tab === "colours"} onClick={() => setTab("colours")}>
          Colours
        </TabButton>
        <TabButton active={tab === "ai"} onClick={() => setTab("ai")}>
          AI
        </TabButton>
      </div>

      {/* Both panels share one grid cell so the dialog keeps a stable size. */}
      <div className="grid [&>*]:col-start-1 [&>*]:row-start-1">
        <section
          className={[
            "space-y-3",
            tab === "ui" ? "" : "invisible pointer-events-none",
          ].join(" ")}
          aria-hidden={tab !== "ui"}
        >
          <label className="flex cursor-pointer items-start gap-2.5 text-sm text-ink">
            <input
              type="checkbox"
              className="mt-0.5 accent-[var(--color-accent)]"
              checked={monospaceFilenames}
              tabIndex={tab === "ui" ? 0 : -1}
              onChange={(e) => {
                const next = e.target.checked;
                setMonospaceFilenames(next);
                applyMonospaceFilenames(next);
              }}
            />
            <span>
              <span className="block">Use monospace font for filenames</span>
              <span className="mt-0.5 block text-xs text-ink-muted">
                When off, file lists use the same proportional font as the rest of
                the UI.
              </span>
            </span>
          </label>
          <label className="flex cursor-pointer items-start gap-2.5 text-sm text-ink">
            <input
              type="checkbox"
              className="mt-0.5 accent-[var(--color-accent)]"
              checked={separateUntracked}
              tabIndex={tab === "ui" ? 0 : -1}
              onChange={(e) => {
                const next = e.target.checked;
                setSeparateUntracked(next);
                applySeparateUntrackedList(next);
              }}
            />
            <span>
              <span className="block">Use separate list for untracked files</span>
              <span className="mt-0.5 block text-xs text-ink-muted">
                When off, untracked files are listed with other unstaged files.
              </span>
            </span>
          </label>
        </section>

        <div
          className={[
            "space-y-5",
            tab === "colours" ? "" : "invisible pointer-events-none",
          ].join(" ")}
          aria-hidden={tab !== "colours"}
        >
          <section>
            <h3 className="mb-2 text-sm font-medium text-ink">Theme</h3>
            <fieldset className="space-y-1.5">
              <legend className="mb-0 text-[0px] leading-none">Theme</legend>
              {THEME_OPTIONS.map((option) => (
                <label
                  key={option.value}
                  className="flex cursor-pointer items-center gap-2.5 text-sm text-ink"
                >
                  <input
                    type="radio"
                    name="theme"
                    className="accent-[var(--color-accent)]"
                    checked={theme === option.value}
                    tabIndex={tab === "colours" ? 0 : -1}
                    onChange={() => selectTheme(option.value)}
                  />
                  {option.label}
                </label>
              ))}
            </fieldset>
          </section>

          <section>
            <h3 className="mb-2 text-sm font-medium text-ink">File status colours</h3>
            <div className="space-y-2.5">
              {STATUS_COLOR_FIELDS.map((field) => (
                <div key={field.key} className="flex items-center gap-3">
                  <span className="w-32 shrink-0 text-sm text-ink">
                    {field.label}
                  </span>
                  <StatusColorSwatch
                    letter={field.letter}
                    color={statusColors[field.key]}
                  />
                  <input
                    type="color"
                    className="h-7 w-7 shrink-0 cursor-pointer appearance-none border-0 bg-transparent p-0 [&::-webkit-color-swatch-wrapper]:p-0 [&::-webkit-color-swatch]:rounded-[3px] [&::-webkit-color-swatch]:border-0"
                    value={statusColors[field.key]}
                    title={`Default ${DEFAULT_STATUS_COLORS[field.key]}`}
                    tabIndex={tab === "colours" ? 0 : -1}
                    onChange={(e) => updateStatusColor(field.key, e.target.value)}
                  />
                  <input
                    type="text"
                    className="w-[5.5rem] shrink-0 rounded-md border border-border bg-surface-overlay px-2 py-1 font-mono text-xs text-ink outline-none focus:border-accent"
                    value={statusColors[field.key]}
                    spellCheck={false}
                    tabIndex={tab === "colours" ? 0 : -1}
                    onChange={(e) => {
                      const raw = e.target.value;
                      setStatusColors((prev) => ({ ...prev, [field.key]: raw }));
                      if (/^#[0-9a-fA-F]{6}$/.test(raw.trim())) {
                        updateStatusColor(field.key, raw.trim());
                      }
                    }}
                    onBlur={() => {
                      const normalized = statusColors[field.key].trim();
                      if (/^#[0-9a-fA-F]{6}$/.test(normalized)) {
                        updateStatusColor(field.key, normalized);
                      } else {
                        setStatusColors(loadStatusColors());
                      }
                    }}
                  />
                </div>
              ))}
            </div>
            <button
              type="button"
              className="btn-secondary mt-3"
              tabIndex={tab === "colours" ? 0 : -1}
              onClick={handleResetColours}
            >
              Reset colours
            </button>
          </section>
        </div>

        <section
          className={[
            "space-y-3",
            tab === "ai" ? "" : "invisible pointer-events-none",
          ].join(" ")}
          aria-hidden={tab !== "ai"}
        >
          <p className="text-sm text-ink-muted">
            GitLibre uses a local Cursor agent to draft commit messages. The
            agent runs on this machine, but the staged diff is sent to
            Cursor-hosted models. Sign in with Cursor to mint a key for
            GitLibre, or paste an existing API key. The key is stored in the OS
            keychain.
          </p>
          {aiError && (
            <div className="rounded-md border border-danger/40 bg-danger/10 px-3 py-2 text-sm text-danger">
              {aiError}
            </div>
          )}
          <label className="block text-sm text-ink">
            Cursor API key
            <input
              type="password"
              className="mt-1 w-full rounded-md border border-border bg-surface-overlay px-2 py-1.5 text-sm text-ink outline-none focus:border-accent"
              value={aiKey}
              placeholder={hasAiKey ? "Key saved in keychain" : "Paste a Cursor API key"}
              autoComplete="off"
              spellCheck={false}
              tabIndex={tab === "ai" ? 0 : -1}
              onChange={(e) => setAiKey(e.target.value)}
            />
          </label>
          <p className="text-xs text-ink-muted">
            {aiSigningIn
              ? "Complete sign-in in your browser. GitLibre will store the minted key when Cursor finishes."
              : hasAiKey
                ? "A key is currently saved."
                : "No key is saved yet."}
            {aiSaved ? " Saved." : ""}
          </p>
          <div className="flex flex-wrap gap-2">
            {aiSigningIn ? (
              <button
                type="button"
                className="btn-secondary"
                tabIndex={tab === "ai" ? 0 : -1}
                onClick={() => void cancelCursorSignIn()}
              >
                Cancel sign-in
              </button>
            ) : (
              <button
                type="button"
                className="btn-primary"
                disabled={aiBusy}
                tabIndex={tab === "ai" ? 0 : -1}
                onClick={() => void signInWithCursor()}
              >
                Sign in with Cursor
              </button>
            )}
            <button
              type="button"
              className="btn-secondary"
              disabled={aiBusy || !aiKey.trim()}
              tabIndex={tab === "ai" ? 0 : -1}
              onClick={() => void saveAiKey()}
            >
              Save key
            </button>
            <button
              type="button"
              className="btn-secondary"
              disabled={aiBusy || !hasAiKey}
              tabIndex={tab === "ai" ? 0 : -1}
              onClick={() => void clearAiKey()}
            >
              Remove key
            </button>
          </div>
          <label className="block text-sm text-ink">
            Model
            <input
              type="text"
              className="mt-1 w-full rounded-md border border-border bg-surface-overlay px-2 py-1.5 font-mono text-sm text-ink outline-none focus:border-accent"
              value={aiModel}
              placeholder={DEFAULT_AI_MODEL}
              spellCheck={false}
              tabIndex={tab === "ai" ? 0 : -1}
              onChange={(e) => {
                setAiModel(e.target.value);
                persistAiModel(e.target.value);
              }}
            />
          </label>
        </section>
      </div>

      <div className="mt-5 flex justify-end">
        <button type="button" className="btn-primary" onClick={onClose}>
          Done
        </button>
      </div>
    </Modal>
  );
}

function TabButton({
  active,
  onClick,
  children,
}: {
  active: boolean;
  onClick: () => void;
  children: string;
}) {
  return (
    <button
      type="button"
      onClick={onClick}
      className={[
        "-mb-px border-b-2 px-3 py-2 text-sm transition",
        active
          ? "border-accent font-medium text-ink"
          : "border-transparent text-ink-muted hover:text-ink",
      ].join(" ")}
    >
      {children}
    </button>
  );
}

function StatusColorSwatch({ letter, color }: { letter: string; color: string }) {
  const ink = contrastingInk(
    /^#[0-9a-fA-F]{6}$/.test(color.trim()) ? color.trim() : "#888888",
  );
  return (
    <span
      className="inline-flex h-5 w-5 shrink-0 items-center justify-center rounded-[3px] font-mono text-[11px] font-bold leading-none"
      style={{ backgroundColor: color, color: ink }}
      aria-hidden
    >
      {letter}
    </span>
  );
}
