import { $ } from "bun";
import { mkdir, mkdtemp, rename, rm } from "node:fs/promises";
import { join } from "node:path";
import { root } from "./project";

const vendor = join(root, "vendor");
const crates = ["fontique", "parley", "skia-bindings"];

async function patchCrate(name: string, version: string) {
    const crate = `${name}-${version}`;
    const staging = await mkdtemp(join(vendor, ".patch-"));
    try {
        const response = await fetch(
            `https://static.crates.io/crates/${name}/${crate}.crate`,
        );
        if (!response.ok) {
            throw new Error(
                `Download failed: ${crate} (HTTP ${response.status})`,
            );
        }
        const archive = join(staging, `${crate}.crate`);
        await Bun.write(archive, response);
        await $`tar -xzf ${archive} -C ${staging}`;

        const source = join(staging, crate);
        const patch = join(import.meta.dir, "patches", `${name}.patch`);
        // Apply to the extracted crate without discovering the enclosing Git repo.
        await $`git apply ${patch}`.cwd(source).env({
            ...process.env,
            GIT_CEILING_DIRECTORIES: staging,
        });

        const destination = join(vendor, name);
        await rm(destination, { recursive: true, force: true });
        await rename(source, destination);
        console.log(`Patched ${name}@${version}`);
    } finally {
        await rm(staging, { recursive: true, force: true });
    }
}

export async function patchDependencies() {
    const lock = Bun.TOML.parse(
        await Bun.file(join(root, "Cargo.lock")).text(),
    ) as { package: { name: string; version: string }[] };
    await mkdir(vendor, { recursive: true });

    for (const name of crates) {
        const matches = lock.package.filter((entry) => entry.name === name);
        if (matches.length !== 1) {
            throw new Error(`Expected exactly one locked version of ${name}`);
        }
        await patchCrate(name, matches[0]!.version);
    }

    console.log("All patches applied.");
}

if (import.meta.main) {
    await patchDependencies();
}
