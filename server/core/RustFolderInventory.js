const {spawn} = require('node:child_process');
const {resolve} = require('node:path');
const {createInterface} = require('node:readline');
const {waitForChildClose} = require('./ChildProcessExit');

async function readInventory(binary, root, signal) {
    signal?.throwIfAborted();
    const child = spawn(binary, ['folder-inventory', resolve(root)], {
        windowsHide:true, stdio:['ignore','pipe','pipe'], signal,
    });
    let stderr = '';
    child.stderr.setEncoding('utf8').on('data', data => {stderr = (stderr + data).slice(-2048);});
    const lines = createInterface({input:child.stdout, crlfDelay:Infinity});
    const done = waitForChildClose(child, {onDrainTimeout: () => lines.close()}).then(({error, code, signal: signalCode}) => {
        if (error) return error;
        return code === 0 ? null : new Error(stderr.trim() || `Rust folder inventory exited (${signalCode || code})`);
    });
    const files = [];
    try {
        for await (const line of lines) {
            signal?.throwIfAborted();
            const batch = JSON.parse(line);
            if (!Array.isArray(batch) || batch.length > 512)
                throw new Error('Invalid Rust folder inventory batch');
            files.push(...batch);
        }
        const error = await done;
        signal?.throwIfAborted();
        if (error) throw error;
        return files;
    } finally {
        lines.close();
        if (child.exitCode === null && child.signalCode === null) child.kill();
        await done;
    }
}

module.exports = {readInventory};
