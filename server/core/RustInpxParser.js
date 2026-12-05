const {spawn} = require('node:child_process');
const {waitForChildClose} = require('./ChildProcessExit');
const readJsonLines = require('./readJsonLines');
const InpxParser = require('./InpxParser');

const infoFiles = ['collection.info', 'structure.info', 'version.info'];

async function parse(binary, file, onFile, onBooks) {
    const child = spawn(binary, ['--stream', file], {windowsHide:true, stdio:['ignore','pipe','pipe']});
    let stderr = '', busy = false, drained = false;
    child.stderr.setEncoding('utf8').on('data', data => {stderr = (stderr + data).slice(-2048);});
    const done = waitForChildClose(child, {
        canDrain: () => !busy,
        onDrainTimeout: () => {drained = true;},
    }).then(({error, code, signal}) => {
        if (error) return error;
        return code === 0 ? null : new Error(stderr.trim() || `Rust INPX reader exited (${signal || code})`);
    });
    const runBusy = async fn => {
        busy = true;
        try { return await fn(); }
        finally { busy = false; }
    };
    let metadata, totalFiles, current = 0, batch = [];
    try {
        for await (const frame of readJsonLines(child.stdout, () => drained)) {
            if (!metadata) {
                if (!Array.isArray(frame.info?.recStruct) || !Number.isSafeInteger(frame.totalFiles) || frame.totalFiles < 3)
                    throw new Error('Invalid Rust INPX header');
                metadata = frame.info;
                totalFiles = frame.totalFiles;
                await runBusy(async() => {
                    await onFile({totalFiles});
                    for (const fileName of infoFiles) await onFile({fileName, current:++current});
                });
            } else if (typeof frame.file === 'string') {
                await runBusy(() => onFile({fileName:frame.file, current:++current}));
            } else if (Array.isArray(frame.records) && frame.records.length > 0 && frame.records.length <= 512) {
                const remaining = 10000 - batch.length;
                batch.push(...frame.records.slice(0, remaining));
                if (batch.length === 10000) {
                    await runBusy(() => onBooks(batch));
                    batch = frame.records.slice(remaining);
                }
            } else {
                throw new Error('Invalid Rust INPX frame');
            }
        }
        const error = await done;
        if (error) throw error;
        if (!metadata || current !== totalFiles) throw new Error('Incomplete Rust INPX stream');
        if (batch.length) await onBooks(batch);
        return metadata;
    } finally {
        if (child.exitCode === null && child.signalCode === null) child.kill();
        await done;
    }
}

class RustInpxParser {
    constructor(binary) {
        this.binary = binary;
    }

    async parse(file, onFile, onBooks) {
        let beganImport = false;
        try {
            this.info = await parse(this.binary, file, onFile, async books => {
                beganImport = true;
                await onBooks(books);
            });
            this.usedRust = true;
        } catch (error) {
            if (beganImport) throw error;
            const fallback = new InpxParser();
            await fallback.parse(file, onFile, onBooks);
            this.info = fallback.info;
        }
    }
}

module.exports = RustInpxParser;
