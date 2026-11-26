import { S3Client } from "bun";
import { basename } from "node:path";

export function createS3AssetStore() {
    const {
        S3_ACCESS_KEY_ID: accessKeyId,
        S3_SECRET_ACCESS_KEY: secretAccessKey,
    } = process.env;
    if (!accessKeyId || !secretAccessKey) {
        throw new Error(
            "S3 requires S3_ACCESS_KEY_ID and S3_SECRET_ACCESS_KEY",
        );
    }

    const client = new S3Client({
        accessKeyId,
        secretAccessKey,
        bucket: process.env.S3_BUCKET || "szunc",
        region: process.env.S3_REGION || "cn-nb2",
        endpoint: process.env.S3_ENDPOINT || "https://cn-nb2.rains3.com",
    });
    const publicBase = new URL(
        process.env.S3_PUBLIC_BASE_URL || "https://szunc.cn-nb2.rains3.com",
    );
    if (
        publicBase.protocol !== "https:" ||
        publicBase.username ||
        publicBase.password ||
        publicBase.search ||
        publicBase.hash
    ) {
        throw new Error("S3_PUBLIC_BASE_URL must be a plain HTTPS URL");
    }
    publicBase.pathname = publicBase.pathname.replace(/\/?$/, "/");

    const key = (tag: string, name: string) => `releases/${tag}/${name}`;
    const url = (tag: string, name: string) => {
        const encodedKey = key(tag, name)
            .split("/")
            .map(encodeURIComponent)
            .join("/");
        return new URL(encodedKey, publicBase).href;
    };

    return {
        url,
        async upload(tag: string, path: string) {
            const name = basename(path);
            const publicUrl = url(tag, name);
            await client.write(key(tag, name), Bun.file(path), {
                acl: "public-read",
                type: "application/octet-stream",
            });
            const response = await fetch(publicUrl, {
                method: "HEAD",
                signal: AbortSignal.timeout(30_000),
            });
            if (!response.ok) {
                throw new Error(
                    `S3 object ${name} is not publicly readable (HTTP ${response.status})`,
                );
            }
            return publicUrl;
        },
    };
}
