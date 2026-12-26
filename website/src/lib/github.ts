// What the site shows from GitHub, read when it builds so the numbers and links
// are real ones: the repo's star count and the newest release's downloads. The
// unauthenticated API allows 60 requests an hour; CI passes its token instead.
// A failed request falls back to plain links to GitHub.

const REPO = "codemode-studio/monodrive";
export const REPO_URL = `https://github.com/${REPO}`;
export const RELEASES_URL = `${REPO_URL}/releases`;

const api = <T>(path: string): Promise<T | null> =>
  fetch(`https://api.github.com/repos/${REPO}${path}`, {
    headers: {
      Accept: "application/vnd.github+json",
      ...(import.meta.env.GITHUB_TOKEN && { Authorization: `Bearer ${import.meta.env.GITHUB_TOKEN}` }),
    },
  })
    .then((res) => (res.ok ? (res.json() as Promise<T>) : null))
    .catch(() => null);

let stars: Promise<number | null> | undefined;

export const githubStars = () =>
  (stars ??= api<{ stargazers_count?: unknown }>("").then((repo) =>
    typeof repo?.stargazers_count === "number" ? repo.stargazers_count : null,
  ));

/** 4, 980, 1.2k, 24k. */
export const formatStars = (n: number) =>
  n < 1000 ? String(n) : `${(n / 1000).toFixed(n < 10_000 ? 1 : 0).replace(/\.0$/, "")}k`;

/** What a release offers: the Mac disk image, Linux packages and AppImages, and the Windows program. */
export type Platform =
  | "macos"
  | "linux"
  | "linuxArm64"
  | "deb"
  | "debArm64"
  | "rpm"
  | "rpmArm64"
  | "appimage"
  | "appimageArm64"
  | "windows";

export interface Download {
  url: string;
}

export interface Release {
  version: string;
  url: string;
  downloads: Partial<Record<Platform, Download>>;
}

interface ApiRelease {
  tag_name: string;
  html_url: string;
  draft: boolean;
  assets: { name: string; browser_download_url: string }[];
}

// The names scripts/release, scripts/release-linux and scripts/release-windows give their files.
const FILES: Record<Platform, RegExp> = {
  macos: /^Monodrive-.+-arm64\.dmg$/,
  linux: /^Monodrive-.+-x86_64-linux\.tar\.gz$/,
  linuxArm64: /^Monodrive-.+-aarch64-linux\.tar\.gz$/,
  deb: /^Monodrive-.+-amd64\.deb$/,
  debArm64: /^Monodrive-.+-arm64\.deb$/,
  rpm: /^Monodrive-.+-x86_64\.rpm$/,
  rpmArm64: /^Monodrive-.+-aarch64\.rpm$/,
  appimage: /^Monodrive-.+-x86_64\.AppImage$/,
  appimageArm64: /^Monodrive-.+-aarch64\.AppImage$/,
  windows: /^Monodrive-.+-windows-x86_64\.exe$/,
};

export type Track = "stable" | "nightly" | "blood";

let releases: Promise<Record<Track, Release | null>> | undefined;

const isBlood = (release: ApiRelease | null | undefined) => Boolean(release?.tag_name.includes("-blood"));

const published = (release: ApiRelease | null | undefined) =>
  release && !release.draft && release.assets.some((a) => FILES.macos.test(a.name) || FILES.linux.test(a.name))
    ? toRelease(release)
    : null;

/** Each track's newest release with downloads. Nightly skips Blood Alpha tags. */
export const trackReleases = () =>
  (releases ??= Promise.all([api<ApiRelease>("/releases/latest"), api<ApiRelease[]>("/releases?per_page=30")]).then(
    ([stable, all]) => {
      const list = all ?? [];
      return {
        stable: isBlood(stable) ? null : published(stable),
        nightly: list.filter((r) => !isBlood(r)).map(published).find(Boolean) ?? null,
        blood: list.filter(isBlood).map(published).find(Boolean) ?? null,
      };
    },
  ));

/** The newest stable release, or the newest nightly before there is one. */
export const latestRelease = () => trackReleases().then((r) => r.stable ?? r.nightly);

const toRelease = (release: ApiRelease): Release => {
  const downloads: Release["downloads"] = {};
  for (const platform of Object.keys(FILES) as Platform[]) {
    const file = release.assets.find((a) => FILES[platform].test(a.name));
    if (file) downloads[platform] = { url: file.browser_download_url };
  }
  return { version: release.tag_name.replace(/^v/, ""), url: release.html_url, downloads };
};
