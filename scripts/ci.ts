import { build } from "./build";
import { patchDependencies } from "./patch";
import { packageBuild } from "./release/package";
import { release } from "./release/publish";
import { prepareBuild, prepareRust } from "./toolchain/setup";
import { architecture, architectures } from "./toolchain/targets";

const [command, ...args] = Bun.argv.slice(2);
switch (command) {
    case "prepare":
    case "build": {
        const requested = args.find((arg) => arg !== "--prepared");
        const targets = requested ? [architecture(requested)] : architectures;
        if (command === "prepare" || !args.includes("--prepared")) {
            await prepareRust(targets);
            await patchDependencies();
        }
        if (command === "prepare") break;

        const buildEnv = await prepareBuild(targets);
        for (const arch of targets) {
            const executable = await build(arch, {
                env: buildEnv(arch),
            });
            await packageBuild(executable, arch);
        }
        break;
    }
    case "release":
        await release();
        break;
    default:
        throw new Error(
            "Usage: bun scripts/ci.ts prepare [x86_64|aarch64] | build [x86_64|aarch64] [--prepared] | release",
        );
}
