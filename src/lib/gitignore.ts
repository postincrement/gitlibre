/** Repo-relative POSIX path with no leading or trailing slashes. */
export function normalizeRepoPath(path: string): string {
  return path.replace(/\\/g, "/").replace(/^\/+|\/+$/g, "");
}

export interface GitignoreMenuTarget {
  path: string;
  directory: boolean;
  label: string;
}

export interface GitignoreMenuChoices {
  files: GitignoreMenuTarget[];
  directories: GitignoreMenuTarget[];
}

/**
 * Ignore choices for one or more working-tree files: the selected files, then
 * the directories shared by every selected path (enclosing directory first).
 */
export function gitignoreMenuChoices(paths: string[]): GitignoreMenuChoices {
  const normalized = [
    ...new Set(paths.map(normalizeRepoPath).filter((path) => path.length > 0)),
  ];
  return {
    files: normalized.map((file) => ({
      path: file,
      directory: false,
      label: file,
    })),
    directories: commonAncestorDirectories(normalized).map((dir) => ({
      path: dir,
      directory: true,
      label: `${dir}/`,
    })),
  };
}

/** Enclosing directory of `path`, then each parent, excluding the repo root. */
export function ancestorDirectories(path: string): string[] {
  const parts = normalizeRepoPath(path).split("/").filter(Boolean);
  const dirs: string[] = [];
  for (let i = parts.length - 1; i >= 1; i -= 1) {
    dirs.push(parts.slice(0, i).join("/"));
  }
  return dirs;
}

function commonAncestorDirectories(paths: string[]): string[] {
  if (paths.length === 0) return [];
  let common = ancestorDirectories(paths[0]!);
  for (const path of paths.slice(1)) {
    const ancestors = new Set(ancestorDirectories(path));
    common = common.filter((dir) => ancestors.has(dir));
  }
  return common;
}
