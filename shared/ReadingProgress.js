// Keep the displayed percentage in the same state as the reader and shelves.
const READ_PERCENT = .999;

function progressPercent(fraction) {
    if (!(Number(fraction) > 0)) return 0;
    if (fraction >= READ_PERCENT) return 100;
    return Math.max(1, Math.min(99, Math.round(fraction * 100)));
}

function visibleProgress(row) {
    return row?.hidden || row?.relinkedTo ? null : row;
}

module.exports = {READ_PERCENT, progressPercent, visibleProgress};
