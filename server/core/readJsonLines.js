// JSON Lines uses LF as its delimiter. U+2028 and U+2029 are valid inside book titles.
module.exports = async function* readJsonLines(stream, wasDrained = () => false) {
    let pending = '';
    try {
        for await (const chunk of stream.setEncoding('utf8')) {
            const lines = chunk.split('\n');
            lines[0] = pending + lines[0];
            pending = lines.pop();
            for (const line of lines) yield JSON.parse(line);
        }
    } catch (error) {
        if (error.code !== 'ERR_STREAM_PREMATURE_CLOSE' || !wasDrained()) throw error;
    }
    if (pending) yield JSON.parse(pending);
};
