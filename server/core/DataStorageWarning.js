const fs = require('node:fs/promises');
const path = require('node:path');

function mountWarning(mounts, id) {
    for (const line of mounts.split('\n')) {
        const [mount, details] = line.split(' - ');
        const fields = mount.split(' ');
        if (!details || fields[0] !== id) continue;
        const filesystem = details.split(' ')[0];
        let reason;
        if (['tmpfs','ramfs','rootfs'].includes(filesystem)) reason = 'Каталог находится на временной файловой системе. Данные могут пропасть при перезапуске NAS.';
        else if (filesystem === 'overlay') reason = 'Данные находятся в слое контейнера и могут пропасть при его пересоздании.';
        else if (/\/volumes\/[a-f0-9]{64}\/_data$/i.test(fields[3])) reason = 'Анонимный том Docker может отсоединиться при обновлении контейнера.';
        return reason ? {filesystem,reason} : null;
    }
    return null;
}

async function detect(directory) {
    if (process.platform !== 'linux' || !directory) return null;
    let handle;
    try {
        if (process.env.INPX_DOCKER_IMAGE !== '1') await fs.access('/.dockerenv');
        handle = await fs.open(path.resolve(directory),'r');
        const info = await fs.readFile('/proc/self/fdinfo/'+handle.fd,'utf8');
        const id = /^mnt_id:\s*(\d+)$/m.exec(info)?.[1];
        return id ? mountWarning(await fs.readFile('/proc/self/mountinfo','utf8'),id) : null;
    } catch {return null;}
    finally {await handle?.close();}
}

module.exports = {detect, mountWarning};
