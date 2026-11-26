import { join } from "node:path";
import { root } from "../project";
import { type Architecture } from "../toolchain/targets";

export const dist = join(root, "dist");

type Platform = "linux" | "win32" | "darwin";
type Artifact = { download: string; update?: string };

// Names match DOWNLOAD_ARTIFACT and UPDATE_ARTIFACT in src/update/mod.rs.
// macOS uses the same archive for downloads and updates.
export const artifacts: Record<Platform, Record<Architecture, Artifact>> = {
    linux: {
        x86_64: {
            download: "szunc-linux-x64.tar.gz",
            update: "szunc-linux-x64",
        },
        aarch64: {
            download: "szunc-linux-arm64.tar.gz",
            update: "szunc-linux-arm64",
        },
    },
    win32: {
        x86_64: {
            download: "szunc-windows-x64.zip",
            update: "szunc-windows-x64.exe",
        },
        aarch64: {
            download: "szunc-windows-arm64.zip",
            update: "szunc-windows-arm64.exe",
        },
    },
    darwin: {
        x86_64: { download: "szunc-macos-intel.zip" },
        aarch64: { download: "szunc-macos-apple-silicon.zip" },
    },
};
