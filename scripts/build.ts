import { chmod } from "node:fs/promises";
import { join } from "node:path";
import { root } from "./project";
import {
    architecture,
    macOSDeploymentTarget,
    rustTarget,
} from "./toolchain/targets";

export {
    type Architecture,
    architecture,
    macOSDeploymentTarget,
    rustTarget,
} from "./toolchain/targets";

const linuxGlibcVersion = "2.17";

export async function build(
    input?: string,
    { env: baseEnv = process.env } = {},
) {
    const arch = architecture(input);
    const target = rustTarget(arch);
    const env = { ...baseEnv };
    const isCI = env.CI === "true";
    const featureArgs = isCI ? ["--no-default-features"] : [];
    const cargoConfig =
        isCI && process.platform === "win32"
            ? [
                  "--config",
                  `target.'cfg(all(windows, target_env = "msvc"))'.rustflags = ["-C", "target-feature=+crt-static", "-C", "link-arg=/DEBUG:NONE"]`,
              ]
            : [];
    const useZig = process.platform === "linux" && isCI;
    const command = useZig ? "zigbuild" : "build";
    const buildTarget = useZig ? `${target}.${linuxGlibcVersion}` : target;

    if (isCI) {
        delete env.SKIA_DEBUG;
        delete env.SKIA_USE_SYSTEM_LIBRARIES;
        delete env.FORCE_SKIA_BINARIES_DOWNLOAD;
        delete env.SKIA_GN_ARGS;
    }

    if (useZig) {
        featureArgs.push("--features", "skia-embed-freetype");
        env.SKIA_ZIG_TARGET = `${arch}-linux-gnu.${linuxGlibcVersion}`;
        env.CLANGCC = join(import.meta.dir, "toolchain", "zig-cc");
        env.CLANGCXX = join(import.meta.dir, "toolchain", "zig-cxx");
        // The wrappers may be checked out without the executable bit.
        await chmod(env.CLANGCC, 0o755);
        await chmod(env.CLANGCXX, 0o755);
    }
    if (process.platform === "darwin") {
        env.MACOSX_DEPLOYMENT_TARGET = macOSDeploymentTarget;
    }

    const metadata = Bun.spawnSync(
        ["cargo", "metadata", "--locked", "--no-deps", "--format-version", "1"],
        { cwd: root, env, stderr: "inherit" },
    );
    if (metadata.exitCode !== 0) {
        throw new Error(`cargo metadata exited with code ${metadata.exitCode}`);
    }
    const { target_directory } = JSON.parse(metadata.stdout.toString()) as {
        target_directory: string;
    };

    console.log(`Building ${buildTarget}`);
    const proc = Bun.spawn(
        [
            "cargo",
            command,
            "--locked",
            "--release",
            "--target",
            buildTarget,
            ...cargoConfig,
            ...featureArgs,
        ],
        {
            cwd: root,
            env,
            stdin: "inherit",
            stdout: "inherit",
            stderr: "inherit",
        },
    );
    const exitCode = await proc.exited;
    if (exitCode !== 0) {
        throw new Error(`cargo ${command} exited with code ${exitCode}`);
    }

    const executable = process.platform === "win32" ? "szunc.exe" : "szunc";
    return join(target_directory, target, "release", executable);
}

if (import.meta.main) {
    await build(Bun.argv[2]!);
}
