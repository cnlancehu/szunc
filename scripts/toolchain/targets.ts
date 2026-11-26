export const architectures = ["x86_64", "aarch64"] as const;
export type Architecture = (typeof architectures)[number];
export const macOSDeploymentTarget = "11.0";

const nativeArchitectures: Partial<Record<NodeJS.Architecture, Architecture>> =
    {
        x64: "x86_64",
        arm64: "aarch64",
    };

const targetSuffixes: Partial<Record<NodeJS.Platform, string>> = {
    win32: "pc-windows-msvc",
    linux: "unknown-linux-gnu",
    darwin: "apple-darwin",
};

export function architecture(
    arch: string | undefined = nativeArchitectures[process.arch],
): Architecture {
    if (arch !== "x86_64" && arch !== "aarch64") {
        throw new Error(`Unsupported architecture: ${arch ?? process.arch}`);
    }
    return arch;
}

export function rustTarget(arch: Architecture) {
    const suffix = targetSuffixes[process.platform];
    if (!suffix) {
        throw new Error(`Unsupported platform: ${process.platform}`);
    }
    return `${arch}-${suffix}`;
}
