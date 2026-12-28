const assert = require('assert/strict');
const fs = require('fs-extra');
const path = require('path');
const os = require('os');
const {execFileSync} = require('child_process');
const {pipeline} = require('stream/promises');
const {ZipFile} = require('yazl');
const StreamZip = require('node-stream-zip');
const {createReleaseArchive, executableNames, rustProgramEntry} = require('../build/release-archive');
const {checkArchivePermissions, extractArchive} = require('./release-archive-smoke-test');

async function temporary(work) {
    const dir = await fs.mkdtemp(path.join(os.tmpdir(), 'inpx-release-zip-'));
    try {await work(dir);} finally {await fs.remove(dir);}
}

async function testReleaseZipPreservesExecutablesAfterNativeExtraction() {
    await temporary(async dir => {
        const source = path.join(dir, 'source files'), archive = path.join(dir, 'release files.zip');
        for (const name of executableNames('linux')) {
            const file = path.join(source, name);
            await fs.outputFile(file, '#!/bin/sh\nprintf "release fixture\\n"\n');
            await fs.chmod(file, 0o644); // Reproduce files copied without +x.
        }
        await fs.outputFile(path.join(source, 'docs/Книга.txt'), 'unchanged UTF-8 metadata');
        await fs.outputFile(path.join(source, '.settings'), 'hidden file');
        await fs.ensureDir(path.join(source, 'empty'));
        for (const target of ['linux','linux-arm64','macos']) {
            await createReleaseArchive(source, archive, target);
            await checkArchivePermissions(archive, target);
        }
        const zip = new StreamZip.async({file:archive});
        try {
            const entries = await zip.entries();
            assert.equal((entries['docs/Книга.txt'].attr >>> 16) & 0o777, 0o644);
            assert.equal((entries['empty/'].attr >>> 16) & 0o777, 0o755);
            assert.equal((await zip.entryData('.settings')).toString(), 'hidden file');
        } finally {await zip.close();}
        const extracted = path.join(dir, 'extracted files');await fs.ensureDir(extracted);
        await extractArchive(archive, extracted);
        assert.equal(await fs.readFile(path.join(extracted,'docs/Книга.txt'),'utf8'), 'unchanged UTF-8 metadata');
        if (process.platform !== 'win32') {
            for (const name of executableNames('linux')) {
                const file = path.join(extracted, name);
                assert.equal((await fs.stat(file)).mode & 0o7777, 0o755);
                assert.equal(execFileSync(file, [], {encoding:'utf8'}), 'release fixture\n');
            }
        }
        assert.equal((await fs.stat(path.join(source,'inpx-web'))).mode & 0o111, 0, 'Packing does not chmod the source');
        const windows = path.join(dir,'windows');
        for (const name of executableNames('win')) await fs.outputFile(path.join(windows,name),'windows payload');
        await createReleaseArchive(windows,archive,'win');
        await checkArchivePermissions(archive,'win');
    });
}

async function testReleaseZipRejectsMissingOrNonExecutablePayload() {
    await temporary(async dir => {
        const archive = path.join(dir,'legacy.zip');
        for (const broken of executableNames('linux')) {
            const zip = new ZipFile(), writing = pipeline(zip.outputStream,fs.createWriteStream(archive));
            for (const name of executableNames('linux')) zip.addBuffer(Buffer.from('payload'),name,{mode:name === broken ? 0o100644 : 0o100755});
            zip.end();await writing;
            await assert.rejects(checkArchivePermissions(archive,'linux'),error => error.message.includes(broken) && error.message.includes('755'));
        }
        await assert.rejects(createReleaseArchive(dir,path.join(dir,'missing.zip'),'linux'),{code:'ENOENT'});
    });
}

async function testIncompleteStandaloneConverterBundlesAreRejected() {
    await temporary(async dir => {
        for (const target of ['linux', 'linux-arm64', 'macos', 'win']) {
            const source = path.join(dir, target);
            const archive = path.join(dir, target + '.zip');
            const programs = executableNames(target);
            const files = [...programs, 'bin/public.json', 'bin/LICENSE.quickjs', 'bin/LICENSE.kindling',
                'bin/LICENSE.mupdf', 'bin/mupdf-source.txt', 'bin/mupdf-third-party.rst',
                'bin/LICENSE.djvulibre','bin/README.ijg','bin/ddjvu-source/BUILD.txt','bin/ddjvu-source/CMakeLists.txt',
                'bin/ddjvu-source/djvulibre_3.5.30.1.orig.tar.xz','bin/ddjvu-source/jpegsrc.v9f.tar.gz'];
            if (target.startsWith('linux')) files.push('bin/djxl', 'bin/djxl-licenses/LICENSE.jpeg-xl');
            if (target === 'win') files.push('bin/7za.exe', 'bin/djxl.exe', 'bin/dwebp.exe', 'vcruntime140.dll', 'bin/vcruntime140.dll');
            for (const name of files) await fs.outputFile(path.join(source, name), 'payload');
            if (target === 'win') await fs.outputFile(path.join(source,'start-portable.cmd'),'"%~dps0inpx-web.exe" --portable %*\r\n');
            await createReleaseArchive(source, archive, target);
            await checkArchivePermissions(archive, target, true, true);

            const extraTool = rustProgramEntry(target, 'catalog');
            await fs.outputFile(path.join(source, extraTool), 'payload');
            await createReleaseArchive(source, archive, target);
            await assert.rejects(checkArchivePermissions(archive, target, true, true),
                error => error.message.includes(extraTool), target + ' must reject a separate Rust executable');
            await fs.unlink(path.join(source, extraTool));

            for (const name of [...programs.slice(1), 'bin/LICENSE.kindling', 'bin/LICENSE.mupdf', 'bin/LICENSE.djvulibre']) {
                const file = path.join(source, name);
                await fs.unlink(file);
                await createReleaseArchive(source, archive, target);
                await assert.rejects(checkArchivePermissions(archive, target, true, true),
                    error => error.message.includes(name), target + ' must reject a missing ' + name);
                await fs.outputFile(file, 'payload');
            }
        }
    });
}

async function testRustPrepackagingNeedsOnlyTheServerBinary() {
    await temporary(async dir => {
        const dist = path.join(dir, 'dist');
        const server = path.join(dir, 'inpx-server');
        const output = path.join(dist, 'linux');
        await fs.outputFile(server, 'standalone server');
        await fs.outputFile(path.join(dist, 'tmp/public/index.html'), '<html></html>');
        for (const program of ['catalog', 'reader'])
            await fs.outputFile(path.join(output, rustProgramEntry('linux', program)), 'old tool');

        execFileSync(process.execPath, [path.resolve(__dirname, '../build/prepkg.js'), 'linux', '--rust'], {
            windowsHide: true,
            env: {...process.env, INPX_BUILD_DIST_DIR: dist, INPX_RUST_SERVER_BINARY: server,
                INPX_RUST_CATALOG_BINARY: path.join(dir, 'missing-catalog'),
                INPX_RUST_READER_BINARY: path.join(dir, 'missing-reader')},
        });
        assert.equal(await fs.readFile(path.join(output, 'inpx-web'), 'utf8'), 'standalone server');
        assert.deepEqual((await fs.readdir(path.join(output, 'bin'))).sort(), ['LICENSE.quickjs', 'public.json']);
        const readme = await fs.readFile(path.join(output, 'readme.html'), 'utf8');
        const ids = [...readme.matchAll(/<h[1-6] id="([^"]+)"/g)].map(match => match[1]);
        assert(ids.includes('оглавление'));
        assert.equal(new Set(ids).size, ids.length, 'Duplicate README heading IDs');
        for (const [, fragment] of readme.matchAll(/href="#([^"]+)"/g))
            assert(ids.includes(decodeURIComponent(fragment)), 'Missing README target: ' + fragment);
        const {repository, version} = require('../package.json');
        assert(readme.includes(`href="https://github.com/${repository}/blob/v${version}/docs/openwrt.md"`));
    });
}

async function testPortableAndX86Archives() {
    await temporary(async dir => {
        const dist = path.join(dir,'dist'), server = path.join(dir,'server');
        await fs.outputFile(path.join(dist,'tmp/public/index.html'),'<html></html>');
        const elf = Buffer.alloc(52);
        elf.set([0x7f,0x45,0x4c,0x46,1,1]);
        elf.writeUInt16LE(3,18);
        const pe = Buffer.alloc(128);
        pe.write('MZ');
        pe.writeUInt32LE(64,0x3c);
        pe.write('PE',64);
        pe.writeUInt16LE(0x14c,68);
        pe.writeUInt16LE(0x10b,88);
        const options = {windowsHide:true, env:{...process.env,INPX_BUILD_DIST_DIR:dist,INPX_RUST_SERVER_BINARY:server}};
        for (const target of ['win','linux-x86-sse2','win-x86-sse2']) {
            const source = path.join(dist,target);
            const label = target === 'win' ? 'win' : target + '-experimental';
            const archive = path.join(dist,'release',`inpx-web-${require('../package.json').version}-${label}.zip`);
            await fs.outputFile(server,target === 'linux-x86-sse2' ? elf : pe);
            execFileSync(process.execPath,[path.resolve(__dirname,'../build/prepkg.js'),target,'--rust'],options);
            execFileSync(process.execPath,[path.resolve(__dirname,'../build/release.js'),target,'--application-only'],options);
            await checkArchivePermissions(archive,target,false,true);
            assert(!await fs.pathExists(path.join(source,'start-portable.bat')));
            if (target === 'win') continue;
            await assert.rejects(checkArchivePermissions(archive,target,true,true),/licenses/);
            const linux = target === 'linux-x86-sse2';
            const header = linux ? elf : pe;
            const programs = executableNames(target);
            for (const file of programs.slice(1)) await fs.outputFile(path.join(source,file),header);
            for (const file of ['LICENSE.fb2cng','fb2cng-source.txt','LICENSE.kindling','LICENSE.mupdf',
                'mupdf-source.txt','mupdf-third-party.rst','mupdf-licenses/example/LICENSE',
                'LICENSE.djvulibre','README.ijg','ddjvu-source/BUILD.txt','ddjvu-source/CMakeLists.txt',
                'ddjvu-source/djvulibre_3.5.30.1.orig.tar.xz','ddjvu-source/jpegsrc.v9f.tar.gz'])
                await fs.outputFile(path.join(source,'bin',file),'notice');
            execFileSync(process.execPath,[path.resolve(__dirname,'../build/release.js'),target],options);
            await checkArchivePermissions(archive,target,true,true);

            const host = Buffer.from(header);
            if (linux) host[4] = 2;
            else {
                host.writeUInt16LE(0x8664,68);
                host.writeUInt16LE(0x20b,88);
            }
            for (const name of programs) {
                await fs.writeFile(path.join(source,name),host);
                await createReleaseArchive(source,archive,target);
                await assert.rejects(checkArchivePermissions(archive,target,true,true),err=>
                    err.message.includes(name) && err.message.includes(linux ? 'ELF32' : 'I386'));
                await fs.writeFile(path.join(source,name),header);
            }
        }
    });
}

module.exports = [testReleaseZipPreservesExecutablesAfterNativeExtraction,testReleaseZipRejectsMissingOrNonExecutablePayload,
    testIncompleteStandaloneConverterBundlesAreRejected, testRustPrepackagingNeedsOnlyTheServerBinary, testPortableAndX86Archives];
