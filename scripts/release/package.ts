import { $ } from "bun";
import { chmod, copyFile, cp, mkdir, mkdtemp, rm } from "node:fs/promises";
import { basename, dirname, join } from "node:path";
import { appVersion, root } from "../project";
import { type Architecture, macOSDeploymentTarget } from "../toolchain/targets";
import { artifacts, dist } from "./artifacts";

async function packageMacOS(executable: string, staging: string, zip: string) {
    const app = join(staging, "SZUNC.app");
    const source = join(root, "package", "macos", basename(app));
    await cp(source, app, {
        recursive: true,
        filter: (path) => basename(path) !== ".gitkeep",
    });

    const contents = join(app, "Contents");
    const binary = join(contents, "MacOS", "szunc");
    const plist = join(contents, "Info.plist");
    await copyFile(executable, binary);
    await chmod(binary, 0o755);

    const template = await Bun.file(plist).text();
    const version = (await appVersion()).split(/[+-]/, 1)[0]!;
    await Bun.write(
        plist,
        template
            .replaceAll("__VERSION__", version)
            .replaceAll("__MINIMUM_SYSTEM_VERSION__", macOSDeploymentTarget),
    );
    await $`/usr/bin/plutil -lint ${plist}`;
    await $`/usr/bin/codesign --force --sign - ${app}`;
    await $`/usr/bin/codesign --verify --strict ${app}`;
    await $`/usr/bin/ditto -c -k --keepParent ${app} ${zip}`;
}

export async function packageBuild(
    executable: string,
    arch: Architecture,
    output = dist,
) {
    const platform = process.platform;
    if (platform !== "linux" && platform !== "win32" && platform !== "darwin") {
        throw new Error(`Unsupported platform: ${platform}`);
    }
    const { download } = artifacts[platform][arch];

    await mkdir(output, { recursive: true });
    const staging = await mkdtemp(join(output, ".package-"));
    try {
        const archive = join(staging, download);
        switch (platform) {
            case "darwin":
                await packageMacOS(executable, staging, archive);
                break;
            case "linux":
                await $`tar -czf ${archive} -C ${dirname(executable)} ${basename(executable)}`;
                break;
            case "win32":
                await $`tar.exe -a -cf ${archive} -C ${dirname(executable)} ${basename(executable)}`;
                break;
        }
        await copyFile(archive, join(output, download));
    } finally {
        await rm(staging, { recursive: true, force: true });
    }
    console.log(`Packaged ${download}`);
}

// Only the manual downloads travel between jobs. Recover the exact binaries
// from those archives before signing them for in-app updates on Forgejo.
export async function prepareArtifacts(output = dist) {
    const downloads: string[] = [];
    const updates: string[] = [];
    for (const { download, update } of Object.values(artifacts).flatMap(
        Object.values,
    )) {
        const path = join(output, download);
        const file = Bun.file(path);
        if (!(await file.exists()) || !file.size) {
            throw new Error(`Missing or empty release artifact: ${path}`);
        }
        downloads.push(path);
        if (!update) continue;

        const name = update.endsWith(".exe") ? "szunc.exe" : "szunc";
        const archive = new Bun.Archive(await file.bytes());
        const binary = (await archive.files(name)).get(name);
        if (!binary?.size) {
            throw new Error(`Missing or empty ${name} in ${download}`);
        }
        const target = join(output, update);
        await Bun.write(target, binary);
        updates.push(target);
    }
    return { downloads, updates };
}
