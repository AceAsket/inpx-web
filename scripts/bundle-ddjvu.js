const {execFileSync} = require('node:child_process');
const {createHash} = require('node:crypto');
const fs = require('node:fs/promises');
const os = require('node:os');
const path = require('node:path');
const {nativeTarget} = require('./bundle-mutool');

const sources = [
    ['https://deb.debian.org/debian/pool/main/d/djvulibre/djvulibre_3.5.30.1.orig.tar.xz',
        'e38eae20427fa7b17787482f1dd00e88b173913d59f5f8bc5175ee40a02872f2'],
    ['https://www.ijg.org/files/jpegsrc.v9f.tar.gz',
        '04705c110cb2469caa79fb71fba3d7bf834914706e9641a4589485c1f832565b'],
];

async function bundleDdjvu(target, bin, sourceDir) {
    const x86 = ['win-x86-sse2', 'linux-x86-sse2'].includes(target);
    if (!target || (x86 ? target.split('-')[0] : target) !== nativeTarget)
        throw new Error('Build ddjvu on the corresponding release host');
    const windows = nativeTarget === 'win';
    const temp = await fs.mkdtemp(path.join(os.tmpdir(), 'inpx-ddjvu-'));
    const run = (program, args) => execFileSync(program, args, {cwd:temp, stdio:'inherit', windowsHide:true});
    try {
        const recipe = path.resolve(__dirname, '../build/ddjvu/CMakeLists.txt');
        await fs.copyFile(recipe, path.join(temp,'CMakeLists.txt'));
        for (const [url, checksum] of sources) {
            const name = path.basename(url);
            const archive = path.join(temp, name);
            if (sourceDir) await fs.copyFile(path.join(sourceDir, name), archive);
            else run('curl', ['--fail', '--location', '--silent', '--show-error', '--retry', '3',
                '--connect-timeout', '20', '--max-time', '180', '--output', name, url]);
            if (createHash('sha256').update(await fs.readFile(archive)).digest('hex') !== checksum)
                throw new Error('Checksum mismatch for ' + name);
            run('tar', ['-xf', name]);
        }
        const flags = windows ? ['-A', x86 ? 'Win32' : 'x64'] : [];
        if (target === 'linux-x86-sse2') {
            flags.push('-DCMAKE_C_COMPILER=i686-linux-gnu-gcc','-DCMAKE_CXX_COMPILER=i686-linux-gnu-g++');
        }
        if (nativeTarget === 'linux') {
            const cpu = x86 ? '-march=i686 -msse2 -mfpmath=sse' : '-march=x86-64 -mtune=generic';
            flags.push('-DCMAKE_C_FLAGS=' + cpu, '-DCMAKE_CXX_FLAGS=' + cpu);
        }
        run('cmake', ['-S', '.', '-B', 'build', '-DCMAKE_BUILD_TYPE=Release', ...flags]);
        run('cmake', ['--build', 'build', '--config', 'Release', '--target', 'ddjvu',
            '--parallel', windows ? '1' : String(Math.min(os.availableParallelism(), 8))]);
        const source = path.join(bin, 'ddjvu-source');
        await fs.mkdir(source, {recursive:true});
        const file = windows ? 'ddjvu.exe' : 'ddjvu';
        await fs.copyFile(path.join(temp,'build',windows ? 'Release' : '',file),path.join(bin,file));
        if (!windows) await fs.chmod(path.join(bin,file),0o755);
        await fs.copyFile(path.join(temp,'djvulibre-3.5.30.1/COPYING'),path.join(bin,'LICENSE.djvulibre'));
        await fs.copyFile(path.join(temp,'jpeg-9f/README'),path.join(bin,'README.ijg'));
        // Ship the matching sources and build instructions with the executable.
        for (const name of ['CMakeLists.txt', ...sources.map(([url]) => path.basename(url))])
            await fs.copyFile(path.join(temp,name),path.join(source,name));
        await fs.writeFile(path.join(source,'BUILD.txt'), [
            'This software is based in part on the work of the Independent JPEG Group.',
            ...sources.map(([url,checksum]) => url + ' SHA256 ' + checksum),
            ...sources.map(([url]) => 'tar -xf ' + path.basename(url)),
            'cmake -S . -B build -DCMAKE_BUILD_TYPE=Release ' + flags.map(arg=>JSON.stringify(arg)).join(' '),
            'cmake --build build --config Release --target ddjvu', '',
        ].join('\n'));
    } finally {
        await fs.rm(temp,{recursive:true,force:true,maxRetries:5,retryDelay:250});
    }
}

module.exports = {bundleDdjvu};
