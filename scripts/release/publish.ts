import { $ } from "bun";
import { basename, join } from "node:path";
import { appVersion, root } from "../project";
import { artifacts, dist } from "./artifacts";
import { signArtifacts } from "./sign";

const forgejoReleases =
    "https://git.lance.hk/api/v1/repos/Lance/szunc-releases/releases";
const forgejoReleaseBranch = "main";
const mirrorOrigin = "https://szunc.cn-nb2.rains3.com";
const installerTemplates = [
    "install.ps1",
    "linux-install.sh",
    "macos-install.sh",
];

type ForgejoAssetStorage = "forgejo" | "s3";

type ForgejoAsset = {
    name: string;
    size: number;
    type?: "attachment" | "external";
    browser_download_url: string;
};

type ForgejoRelease = {
    id: number;
    draft: boolean;
    assets: ForgejoAsset[];
};

async function digest(path: string) {
    const hash = new Bun.CryptoHasher("sha256");
    for await (const chunk of Bun.file(path).stream()) hash.update(chunk);
    return hash.digest("hex");
}

async function uploadGitHubAsset(
    uploadUrl: string,
    token: string,
    path: string,
) {
    const url = new URL(uploadUrl.split("{", 1)[0]!);
    if (url.origin !== "https://uploads.github.com") {
        throw new Error(`Unexpected GitHub asset upload origin: ${url.origin}`);
    }
    const name = basename(path);
    url.searchParams.set("name", name);
    const upload = () =>
        fetch(url, {
            method: "POST",
            headers: {
                Accept: "application/vnd.github+json",
                Authorization: `Bearer ${token}`,
                "Content-Type": "application/octet-stream",
                "X-GitHub-Api-Version": "2022-11-28",
            },
            body: Bun.file(path),
            redirect: "error",
            signal: AbortSignal.timeout(120_000),
        });

    let response = await upload();
    // Retry 404s from the uploads endpoint while the draft becomes visible.
    for (const delay of [1_000, 3_000, 7_000]) {
        if (response.status !== 404) break;
        await response.body?.cancel();
        await Bun.sleep(delay);
        response = await upload();
    }
    if (!response.ok) {
        throw new Error(
            `GitHub upload failed for ${name} (HTTP ${response.status}): ${await response.text()}`,
        );
    }
    await response.body?.cancel();
}

async function publishGitHubDraft(
    tag: string,
    repo: string,
    commit: string,
    token: string,
    prerelease: boolean,
    files: string[],
) {
    let current =
        await $`gh release view ${tag} --repo ${repo} --json isDraft,assets,uploadUrl`
            .quiet()
            .nothrow();
    if (current.exitCode !== 0) {
        const error = current.stderr.toString().trim();
        if (error !== "release not found") {
            throw new Error(
                `Unable to look up GitHub release ${tag}: ${error}`,
            );
        }
        current =
            await $`gh api --method POST repos/${repo}/releases -f tag_name=${tag} -f target_commitish=${commit} -f name=${tag} -F draft=true -F prerelease=${String(prerelease)} -F generate_release_notes=true --jq '{isDraft: .draft, assets: .assets, uploadUrl: .upload_url}'`.quiet();
    }

    const github = current.json() as {
        isDraft: boolean;
        uploadUrl: string;
        assets: { name: string; digest: string }[];
    };
    const expected = new Map(files.map((path) => [basename(path), path]));
    if (!github.isDraft) {
        throw new Error(`GitHub release ${tag} is already published`);
    }
    for (const asset of github.assets) {
        const path = expected.get(asset.name);
        if (!path || asset.digest !== `sha256:${await digest(path)}`) {
            throw new Error(
                `Unexpected asset on GitHub draft ${tag}: ${asset.name}`,
            );
        }
        expected.delete(asset.name);
    }
    for (const path of expected.values()) {
        await uploadGitHubAsset(github.uploadUrl, token, path);
    }
}

export async function publishForgejo(
    tag: string,
    token: string,
    prerelease: boolean,
    files: string[],
    storage: ForgejoAssetStorage,
) {
    async function forgejo(path: string, init?: RequestInit) {
        const headers = new Headers(init?.headers);
        headers.set("Authorization", `token ${token}`);
        headers.set("Accept", "application/json");
        return fetch(forgejoReleases + path, {
            ...init,
            headers,
            redirect: "error",
            signal: AbortSignal.timeout(120_000),
        });
    }

    async function check(response: Response) {
        if (!response.ok) {
            throw new Error(
                `Forgejo returned HTTP ${response.status}: ${await response.text()}`,
            );
        }
        return response;
    }

    const json = { "Content-Type": "application/json" };
    let response = await forgejo(`/tags/${encodeURIComponent(tag)}`);
    if (response.status === 404) {
        // Keep the release hidden until all asset links are registered.
        response = await forgejo("", {
            method: "POST",
            headers: json,
            body: JSON.stringify({
                tag_name: tag,
                target_commitish: forgejoReleaseBranch,
                name: tag,
                draft: true,
                hide_archive_links: true,
                prerelease,
            }),
        });
    }
    const release = (await (await check(response)).json()) as ForgejoRelease;

    for (const path of files) {
        const name = basename(path);
        const file = Bun.file(path);
        const mirrorUrl =
            storage === "s3"
                ? `${mirrorOrigin}/${encodeURIComponent(tag)}/${encodeURIComponent(name)}`
                : undefined;
        const existing = release.assets.find((asset) => asset.name === name);
        if (existing) {
            const matches = mirrorUrl
                ? existing.type === "external" &&
                  existing.browser_download_url === mirrorUrl
                : existing.type !== "external" && existing.size === file.size;
            if (!matches) {
                throw new Error(
                    `Existing Forgejo attachment does not match the selected storage or file: ${name}`,
                );
            }
            continue;
        }
        if (!release.draft) {
            throw new Error(`Published Forgejo release is missing ${name}`);
        }
        const body = new FormData();
        if (mirrorUrl) {
            body.set("external_url", mirrorUrl);
        } else {
            body.set("attachment", file, name);
        }
        const query = new URLSearchParams({ name });
        await check(
            await forgejo(`/${release.id}/assets?${query}`, {
                method: "POST",
                body,
            }),
        );
    }

    if (release.draft) {
        await check(
            await forgejo(`/${release.id}`, {
                method: "PATCH",
                headers: json,
                body: JSON.stringify({
                    draft: false,
                    target_commitish: forgejoReleaseBranch,
                }),
            }),
        );
    }
}

export async function release() {
    const { FORGEJO_TOKEN, GH_TOKEN, GITHUB_REPOSITORY, GITHUB_SHA } =
        process.env;
    if (!FORGEJO_TOKEN || !GH_TOKEN || !GITHUB_REPOSITORY || !GITHUB_SHA) {
        throw new Error(
            "Release requires FORGEJO_TOKEN and GitHub Actions credentials",
        );
    }

    const storage = process.env.FORGEJO_ASSET_STORAGE || "forgejo";
    if (storage !== "forgejo" && storage !== "s3") {
        throw new Error(`Unknown Forgejo asset storage: ${storage}`);
    }

    const version = await appVersion();
    const tag =
        process.env.GITHUB_REF_TYPE === "tag"
            ? process.env.GITHUB_REF_NAME
            : version;
    if (!tag || tag.replace(/^v/, "") !== version) {
        throw new Error(`Tag ${tag} does not match Cargo version ${version}`);
    }
    const prerelease = version.split("+", 1)[0]!.includes("-");

    const targets = Object.values(artifacts).flatMap(Object.values);
    const names = targets.flatMap(({ download, update }) =>
        update ? [download, update] : [download],
    );
    const buildFiles = [...new Set(names)].map((name) => join(dist, name));
    for (const path of buildFiles) {
        if (!(await Bun.file(path).exists())) {
            throw new Error(`Missing release artifact: ${path}`);
        }
    }
    const installerFiles: string[] = [];
    for (const name of installerTemplates) {
        const template = await Bun.file(join(root, "package", name)).text();
        const script =
            name === "install.ps1"
                ? template.replace(
                      /^([ \t]*\$version = ')[^'\r\n]+'/m,
                      (_, prefix: string) => `${prefix}${tag}'`,
                  )
                : template.replaceAll("__VERSION__", tag);
        const path = join(dist, name);
        await Bun.write(path, script);
        installerFiles.push(path);
    }
    const icon = join(dist, "icon.svg");
    await Bun.write(icon, Bun.file(join(root, "assets", "szunc-icon.svg")));
    installerFiles.push(icon);

    await signArtifacts(buildFiles);
    const signatures = buildFiles.map((path) => `${path}.sig`);
    const releaseFiles = [...buildFiles, ...installerFiles, ...signatures];

    await publishGitHubDraft(
        tag,
        GITHUB_REPOSITORY,
        GITHUB_SHA,
        GH_TOKEN,
        prerelease,
        releaseFiles,
    );

    await publishForgejo(tag, FORGEJO_TOKEN, prerelease, releaseFiles, storage);
}
