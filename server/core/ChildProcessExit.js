function waitForChildClose(child, {onDrainTimeout, canDrain, drainMs = 250} = {}) {
    return new Promise(resolve => {
        let settled = false;
        let spawnError;
        let drainTimer;
        const finish = result => {
            if (settled) return;
            settled = true;
            clearTimeout(drainTimer);
            resolve(result);
        };
        const readBytes = () => (child.stdout?.bytesRead ?? 0) + (child.stderr?.bytesRead ?? 0);
        child.on('error', error => {
            if (!spawnError) spawnError = error;
            if (child.pid === undefined) finish({error});
        });
        child.once('close', (code, signal) => finish({error: spawnError, code, signal}));
        child.once('exit', (code, signal) => {
            if (settled) return;
            let lastBytes = readBytes();
            const armDrain = () => {
                // On Windows, a concurrent spawn in another thread can inherit a
                // child's stdio pipe handles, preventing EOF and the 'close' event
                // after the child process exits.
                drainTimer = setTimeout(() => {
                    if (settled) return;
                    const currentBytes = readBytes();
                    const buffered = [child.stdout, child.stderr].some(stream => stream && stream.readableLength > 0);
                    if (currentBytes !== lastBytes || buffered || (canDrain && !canDrain())) {
                        lastBytes = currentBytes;
                        armDrain();
                        return;
                    }
                    onDrainTimeout?.();
                    for (const stream of [child.stdin, child.stdout, child.stderr]) stream?.destroy();
                    finish({error: spawnError, code, signal});
                }, drainMs);
                drainTimer.unref?.();
            };
            armDrain();
        });
    });
}

module.exports = {waitForChildClose};
