import { $ } from "bun";
import { existsSync } from "node:fs";
import { mkdir, mkdtemp, unlink } from "node:fs/promises";
import { tmpdir } from "node:os";
import { delimiter, isAbsolute, join } from "node:path";
import { type Architecture, rustTarget } from "./targets";

async function prepareWindowsLlvm(
    visualStudio: string,
    programFiles: string,
    env: NodeJS.ProcessEnv,
) {
    const bundledLlvm = join(visualStudio, "VC", "Tools", "Llvm");
    const candidates = [
        join(bundledLlvm, "x64"),
        bundledLlvm,
        join(programFiles, "LLVM"),
    ];
    for (const home of candidates) {
        const bin = join(home, "bin");
        const clang = join(bin, "clang-cl.exe");
        if (!existsSync(clang) || !existsSync(join(bin, "libclang.dll")))
            continue;

        const version = Bun.spawnSync([clang, "--version"], { env });
        const major = version.stdout
            .toString()
            .match(/clang version (\d+)/)?.[1];
        // The MSVC 14.52 STL in windows-latest requires Clang 22 or newer.
        if (version.exitCode === 0 && Number(major) >= 22) return home;
    }

    const version = "22.1.8";
    const filename = `LLVM-${version}-win64.exe`;
    const home = env.RUNNER_TEMP
        ? join(env.RUNNER_TEMP, `szunc-llvm-${version}`)
        : await mkdtemp(join(tmpdir(), "szunc-llvm-"));
    await mkdir(home, { recursive: true });
    const installer = join(home, filename);
    console.log(`Downloading LLVM ${version} for the Windows build`);
    const response = await fetch(
        `https://github.com/llvm/llvm-project/releases/download/llvmorg-${version}/${filename}`,
    );
    if (!response.ok)
        throw new Error(`LLVM download failed: HTTP ${response.status}`);
    await Bun.write(installer, response);

    const hash = new Bun.CryptoHasher("sha256");
    for await (const chunk of Bun.file(installer).stream()) hash.update(chunk);
    const expected =
        "16e5709785fef73c854646241c4a92c5cd574318d1b33c63330dd7721903e55c";
    if (hash.digest("hex") !== expected)
        throw new Error("LLVM download checksum mismatch");

    const sevenZip = Bun.which("7z") ?? join(programFiles, "7-Zip", "7z.exe");
    await $`${sevenZip} x ${installer} ${`-o${home}`} -y -bso0 -bsp0`;
    await unlink(installer);
    return home;
}

function msvcEnvironment(
    arch: Architecture,
    vcvarsDir: string,
    baseEnv: NodeJS.ProcessEnv,
) {
    const target = arch === "x86_64" ? "x64" : "x64_arm64";
    const result = Bun.spawnSync(
        [
            "cmd.exe",
            "/d",
            "/u",
            "/s",
            "/c",
            `call vcvarsall.bat ${target} >nul && set`,
        ],
        { cwd: vcvarsDir, env: baseEnv, stderr: "inherit" },
    );
    if (result.exitCode !== 0) {
        throw new Error(
            `vcvarsall.bat ${target} exited with code ${result.exitCode}`,
        );
    }

    const env: NodeJS.ProcessEnv = {};
    for (const line of result.stdout.toString("utf16le").split(/\r?\n/)) {
        const equals = line.indexOf("=");
        if (equals > 0) env[line.slice(0, equals)] = line.slice(equals + 1);
    }
    return env;
}

export async function prepareRust(architectures: readonly Architecture[]) {
    const targets = architectures.map(rustTarget);
    await $`rustup toolchain install stable --profile minimal`;
    await $`rustup target add --toolchain stable ${targets}`;
}

export async function prepareBuild(
    architectures: readonly Architecture[],
): Promise<(arch: Architecture) => NodeJS.ProcessEnv> {
    const env: NodeJS.ProcessEnv = {
        ...process.env,
        RUSTUP_TOOLCHAIN: "stable",
    };

    switch (process.platform) {
        case "linux": {
            const packages = [
                "clang",
                "libclang-dev",
                "cmake",
                "ninja-build",
                "pkg-config",
                "python3-venv",
            ];
            if (
                env.CI !== "true" &&
                process.arch === "x64" &&
                architectures.includes("aarch64")
            ) {
                packages.push("g++-aarch64-linux-gnu");
            }
            await $`sudo apt-get update`;
            await $`sudo apt-get install -y ${packages}`;

            const venv = env.RUNNER_TEMP
                ? join(env.RUNNER_TEMP, "szunc-zigbuild")
                : await mkdtemp(join(tmpdir(), "szunc-zigbuild-"));
            const bin = join(venv, "bin");
            const python = join(bin, "python");
            await $`python3 -m venv ${venv}`;
            await $`${python} -m pip install cargo-zigbuild ziglang==0.15.2`;
            env.PATH = [bin, env.PATH].filter(Boolean).join(delimiter);
            env.CARGO_ZIGBUILD_PYTHON_PATH = python;
            env.CARGO_ZIGBUILD_ZIG_PATH = join(bin, "python-zig");
            return () => env;
        }

        case "darwin": {
            const xcode = (await $`xcode-select -p`.text()).trim();
            env.LIBCLANG_PATH = join(
                xcode,
                "Toolchains",
                "XcodeDefault.xctoolchain",
                "usr",
                "lib",
            );
            return () => env;
        }

        case "win32": {
            const programFiles = env.ProgramFiles;
            if (!programFiles) throw new Error("Missing ProgramFiles");
            const vswhere = join(
                env["ProgramFiles(x86)"] ?? programFiles,
                "Microsoft Visual Studio",
                "Installer",
                "vswhere.exe",
            );
            const installPath = (
                await $`${vswhere} -latest -products '*' -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath -utf8`.text()
            ).trim();
            if (!installPath)
                throw new Error("Visual Studio C++ tools were not found");

            env.LLVM_HOME ??=
                env.CI === "true"
                    ? await prepareWindowsLlvm(installPath, programFiles, env)
                    : join(programFiles, "LLVM");
            const llvmBin = join(env.LLVM_HOME, "bin");
            env.LIBCLANG_PATH ??= llvmBin;
            env.CLANG_PATH ??= join(llvmBin, "clang.exe");
            const clang = join(llvmBin, "clang-cl.exe");
            const resourceDir = Bun.spawnSync([clang, "-print-resource-dir"], {
                env,
                stderr: "inherit",
            });
            if (resourceDir.exitCode !== 0)
                throw new Error("Unable to find the Clang resource directory");

            const resourcePath = resourceDir.stdout.toString().trim();
            if (!resourcePath)
                throw new Error("Clang returned an empty resource directory");
            const absoluteResourcePath = isAbsolute(resourcePath)
                ? resourcePath
                : join(env.LLVM_HOME, resourcePath);
            env.BINDGEN_EXTRA_CLANG_ARGS = [
                env.BINDGEN_EXTRA_CLANG_ARGS,
                `-resource-dir="${absoluteResourcePath.replaceAll("\\", "/")}"`,
            ]
                .filter(Boolean)
                .join(" ");
            const vcvarsDir = join(installPath, "VC", "Auxiliary", "Build");
            return (arch) => msvcEnvironment(arch, vcvarsDir, env);
        }

        default:
            throw new Error(`Unsupported platform: ${process.platform}`);
    }
}
