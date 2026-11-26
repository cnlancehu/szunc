import { createPrivateKey, createPublicKey, sign } from "node:crypto";
import { join } from "node:path";
import { root } from "../project";

export async function signArtifacts(paths: string[]) {
    const pem = process.env.CODESIGN_PRIVATE_KEY;
    if (!pem) throw new Error("Missing CODESIGN_PRIVATE_KEY");

    const key = createPrivateKey(pem);
    if (key.asymmetricKeyType !== "ed25519")
        throw new Error("Invalid key type");

    const publicKey = createPublicKey(key).export({
        format: "der",
        type: "spki",
    });
    const expected = await Bun.file(join(root, "assets", "public.key")).bytes();
    if (!publicKey.subarray(-32).equals(expected)) {
        throw new Error(
            "CODESIGN_PRIVATE_KEY does not match assets/public.key",
        );
    }

    for (const path of paths) {
        const data = await Bun.file(path).bytes();
        await Bun.write(`${path}.sig`, sign(null, data, key));
    }
}
