import { $ } from "bun";
import { chmod, copyFile, cp, mkdir, mkdtemp, rm } from "node:fs/promises";
import { basename, dirname, join } from "node:path";
import { appVersion, root } from "../project";
import { type Architecture, macOSDeploymentTarget } from "../toolchain/targets";
import { artifacts, dist } from "./artifacts";

async function packageMacOS(executable: string, staging: string, zip: string) {
    const app = join(staging, "SZU Net Client.app");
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
    const { download, update } = artifacts[platform][arch];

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
        if (update) {
            await copyFile(executable, join(output, update));
        }
    } finally {
        await rm(staging, { recursive: true, force: true });
    }
    console.log(`Packaged ${download}`);
}
