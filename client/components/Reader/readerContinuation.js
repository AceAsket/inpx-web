import {READ_PERCENT} from '../../../shared/ReadingProgress';
import {canRead} from '../../../shared/BookFormats';

// Only a transition in the reader should put a new volume in "Читаю".
// Use the same next unread book as the series page, not the card's literal next number.
export async function queueNextVolume(api, {book, uid, userId, generation, config}, isCurrent) {
    const name = String(book?.series || '').trim();
    if (!name || name === '?' || !userId || !config.profileAuthorized || userId !== config.currentUserId || !isCurrent()) return;
    const access = {userId, suppressProfileLogin:true, suppressAccessLogin:true};
    const {next, read} = await api.catalogEntity({kind:'series', name, limit:1}, access);
    if (!isCurrent() || !read || !next?._uid || next._uid === uid || next._readerProgress ||
        !canRead(next.ext, config) || (book.serno > 0 && !(Number(next.serno) > Number(book.serno)))) return;

    // Hidden and relinked positions may be absent from catalogue previews.
    // A concurrent first write or a cleared history must win over the suggestion.
    const {progress, progressGeneration} = await api.getReaderState(next._uid, access);
    if (!isCurrent() || generation !== progressGeneration || !progress || progress.hidden ||
        progress.relinkedTo || progress.revision || progress.updatedAt || progress.percent > 0 ||
        progress.pageIndex > 0 || progress.sectionId || progress.textOffset > 0) return;
    await api.updateReaderProgress(next._uid, {percent:0, baseRevision:0, generation}, access);
}

export function readerCompletion(previous, saved) {
    // A partial response must not erase the last confirmed position or repeat a completion.
    const percent = saved?.percent;
    if (!Number.isFinite(percent) || percent < 0 || percent > 1)
        return {percent:previous, finished:false};
    const finished = previous < READ_PERCENT && percent >= READ_PERCENT &&
        !saved.conflict && !saved.reset && !saved.generationMismatch && !saved.hidden && !saved.relinkedTo;
    return {percent, finished};
}
