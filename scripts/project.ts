import { join, resolve } from "node:path";

export const root = resolve(import.meta.dir, "..");

export async function appVersion() {
    const manifest = Bun.TOML.parse(
        await Bun.file(join(root, "Cargo.toml")).text(),
    ) as { package: { version: string } };
    return manifest.package.version;
}
