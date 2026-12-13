// One instance per authenticated session, shared by the library and the reader.
// The server has no preference revision. Discard snapshots taken before a newer
// read or a local edit, and serialize writes in the order the user made them.
function createReaderThemeSync(userId, initial, readConfig, apply) {
    const controller = new AbortController();
    const {signal} = controller;
    let confirmed = initial === true, pending = null, revision = 0, edit = 0;
    let timer, reading = false, requested = false, tail = Promise.resolve();

    function snapshot() {
        return ++revision;
    }

    function accept(stamp, value) {
        if (signal.aborted || pending !== null || stamp !== revision || typeof value !== 'boolean') return false;
        confirmed = value;
        apply(value);
        return true;
    }

    function schedule() {
        if (!requested || signal.aborted || pending !== null || timer || reading) return;
        timer = setTimeout(async() => {
            timer = null;
            if (pending !== null || signal.aborted) return;
            requested = false;
            reading = true;
            const stamp = snapshot();
            try {
                const config = await readConfig(userId, signal);
                const profile = config?.currentUserProfile;
                if (config?.profileAuthorized && profile?.id === userId && !profile.anonymousProfile)
                    accept(stamp, profile.readerPreferences?.followAppTheme === true);
            } catch {
                // Offline is not a preference. Reconnect or visibility will retry.
            } finally {
                reading = false;
                schedule();
            }
        }, 100);
    }

    function refresh() {
        requested = true;
        if (reading) revision++;
        schedule();
    }

    function stage(value) {
        if (signal.aborted) return;
        revision++;
        edit++;
        pending = value;
        apply(value);
    }

    function save(patch, send) {
        const changesTheme = typeof patch.followAppTheme === 'boolean';
        if (changesTheme) stage(patch.followAppTheme);
        const ticket = edit, stamp = revision;
        const operation = tail.then(async() => {
            if (signal.aborted) return;
            try {
                const result = await send(signal);
                if (signal.aborted) return;
                const value = result?.preferences?.followAppTheme;
                if (changesTheme) {
                    confirmed = typeof value === 'boolean' ? value : patch.followAppTheme;
                } else {
                    accept(stamp, value);
                }
                return result;
            } catch (error) {
                if (!signal.aborted) throw error;
            } finally {
                if (!signal.aborted && changesTheme && ticket === edit) {
                    pending = null;
                    revision++;
                    apply(confirmed);
                    schedule();
                }
            }
        });
        tail = operation.catch(() => {});
        return operation;
    }

    function dispose() {
        clearTimeout(timer);
        controller.abort();
    }

    return {userId, snapshot, accept, refresh, stage, save, dispose, signal,
        get value() { return pending ?? confirmed; }};
}

module.exports = {createReaderThemeSync};
