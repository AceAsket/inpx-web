const assert = require('assert/strict');
const fs = require('fs-extra');
const path = require('path');
const os = require('os');
const {execFile, execFileSync, spawn, spawnSync} = require('child_process');
const {promisify} = require('node:util');
const StreamZip = require('node-stream-zip');
const {executableNames,rustProgramEntry,isWindows,experimentalTargets} = require('../build/release-archive');

const djvuFiles = ['bin/LICENSE.djvulibre','bin/README.ijg','bin/ddjvu-source/BUILD.txt',
    'bin/ddjvu-source/CMakeLists.txt','bin/ddjvu-source/djvulibre_3.5.30.1.orig.tar.xz','bin/ddjvu-source/jpegsrc.v9f.tar.gz'];

function checkX86Binary(binary, windows) {
    if (windows) {
        assert.equal(binary.toString('ascii',0,2),'MZ','Expected a Windows executable');
        const pe = binary.readUInt32LE(0x3c);
        assert.equal(binary.readUInt32LE(pe),0x4550,'Expected PE signature');
        assert.equal(binary.readUInt16LE(pe+4),0x14c,'Expected IMAGE_FILE_MACHINE_I386');
        assert.equal(binary.readUInt16LE(pe+24),0x10b,'Expected PE32');
    } else {
        assert.equal(binary.subarray(0,6).toString('hex'),'7f454c460101','Expected little-endian ELF32');
        assert.equal(binary.readUInt16LE(18),3,'Expected EM_386');
    }
}

async function checkExperimentalArchive(zip, entries, target, converters) {
    const windows = isWindows(target);
    const programs = executableNames(target,converters);
    const files = ['bin/LICENSE.quickjs','bin/public.json',...programs,'readme.html'];
    if (windows) files.push('start-portable.cmd');
    if (converters) files.push('bin/LICENSE.fb2cng','bin/fb2cng-source.txt','bin/LICENSE.kindling',
        'bin/LICENSE.mupdf','bin/mupdf-source.txt','bin/mupdf-third-party.rst',...djvuFiles);
    const actual = Object.keys(entries).filter(name=>!entries[name].isDirectory);
    const notices = name=>name.startsWith('bin/mupdf-licenses/');
    if (converters) assert(actual.some(notices),'Missing MuPDF third-party licenses');
    assert.deepEqual(actual.filter(name=>!converters || !notices(name)).sort(),files.sort());
    for (const file of files) assert(entries[file].size, 'Empty file: ' + file);
    // Both build runners are x64. Reject a host program even if it runs in CI.
    for (const program of programs) {
        try { checkX86Binary(await zip.entryData(program),windows); }
        catch (error) { throw new Error(program+': '+error.message,{cause:error}); }
    }
}

async function checkArchivePermissions(archive, target, converters = true, rust = false, classic = false) {
    const zip = new StreamZip.async({file:archive});
    try {
        const entries = await zip.entries();
        if (classic) assert(!entries['bin/' + require('../server/core/RustAuthState').fileName], 'Unexpected Rust authentication module in the classic Node.js archive');
        for (const program of ['server','catalog','reader']) {
            const name = rustProgramEntry(target,program);
            if (classic) assert(!entries[name], 'Unexpected Rust server component in the classic Node.js archive: ' + name);
            if (rust) {
                assert(!entries[name], 'Unexpected separate executable in the Rust standalone archive: ' + name);
                continue;
            }
            const required = process.env[program==='server' ? 'INPX_SMOKE_REQUIRE_RUST_HTTP' : 'INPX_SMOKE_REQUIRE_RUST_CATALOG']==='true';
            if (required || entries[name]) {
                assert(entries[name] && !entries[name].isDirectory,`Missing Rust executable: ${name}`);
                if (!isWindows(target)) assert.equal((entries[name].attr >>> 16) & 0o7777,0o755);
            }
        }
        if (rust) {
            assert(entries['bin/public.json'] && !entries['bin/public.json'].isDirectory,'Missing packaged web application');
            if (isWindows(target)) {
                assert(entries['start-portable.cmd']?.size, 'Missing start-portable.cmd');
                const launcher = (await zip.entryData('start-portable.cmd')).toString('utf8');
                assert(launcher.includes('"%~dps0inpx-web.exe" --portable %*\r\n'), 'Invalid portable launcher');
            }
            if (experimentalTargets.includes(target))
                await checkExperimentalArchive(zip,entries,target,converters);
            assert(!Object.keys(entries).some(name=>/\.(?:node|wasm)$|(?:^|\/)node(?:\.exe)?$/i.test(name)),
                'Rust archive must not contain Node runtimes, addons or its authentication module');
            if (converters && !experimentalTargets.includes(target)) {
                const required = ['bin/LICENSE.kindling', 'bin/LICENSE.quickjs', 'bin/public.json',
                    'bin/LICENSE.mupdf', 'bin/mupdf-source.txt', 'bin/mupdf-third-party.rst', ...djvuFiles];
                if (target.startsWith('linux'))
                    required.push('bin/djxl', 'bin/djxl-licenses/LICENSE.jpeg-xl');
                if (target === 'win')
                    required.push('bin/7za.exe', 'bin/djxl.exe', 'bin/dwebp.exe', 'vcruntime140.dll', 'bin/vcruntime140.dll');
                for (const name of required)
                    assert(entries[name]?.size > 0 && !entries[name].isDirectory, `Missing or empty standalone file: ${name}`);
            }
        }
        for (const name of executableNames(target, converters)) {
            assert(entries[name] && !entries[name].isDirectory, `Missing release executable: ${name}`);
            assert(entries[name].size > 0, `Empty release executable: ${name}`);
            if (!isWindows(target))
                assert.equal((entries[name].attr >>> 16) & 0o7777, 0o755, `ZIP must store mode 755 for ${name}`);
        }
    } finally { await zip.close(); }
}

async function extractArchive(archive, directory) {
    // Use the platform's extractor, without repairing permissions afterwards.
    // Our Node ZIP reader writes fresh files and cannot verify this contract.
    if (process.platform === 'win32') {
        // Use Windows' ZIP extractor: Git's tar treats D: as a remote host,
        // and some system tar versions cannot extract UTF-8 ZIP filenames.
        const powershell = path.join(process.env.SystemRoot || 'C:\\Windows','System32','WindowsPowerShell','v1.0','powershell.exe');
        execFileSync(powershell, ['-NoLogo','-NoProfile','-NonInteractive','-Command',
            "$ErrorActionPreference='Stop'; [void][Reflection.Assembly]::LoadWithPartialName('System.IO.Compression.FileSystem'); [IO.Compression.ZipFile]::ExtractToDirectory($env:INPX_RELEASE_TEST_ARCHIVE,$env:INPX_RELEASE_TEST_DIRECTORY)"],
        {stdio:'inherit',windowsHide:true,env:{...process.env,INPX_RELEASE_TEST_ARCHIVE:path.resolve(archive),INPX_RELEASE_TEST_DIRECTORY:directory}});
    } else execFileSync('unzip', ['-q', path.resolve(archive), '-d', directory], {stdio:'inherit'});
}

async function checkFirstRun(binary) {
    const version = require('../package.json').version;
    const windows = process.platform === 'win32';
    const dir = await fs.realpath(await fs.mkdtemp(path.join(os.tmpdir(), 'inpx-first-run-')));
    try {
        const exe = path.join(dir, windows ? 'inpx-web.exe' : 'inpx-web');
        await fs.copyFile(binary, exe);
        const env = {...process.env, INPX_LIBRARY_SOURCES:'', LIBRARY_SOURCES:'', LIBDIR:'', INPX:''};
        const options = {cwd:dir, windowsHide:true, encoding:'utf8', timeout:20000, env};
        if (windows) {
            const info = JSON.parse(execFileSync('powershell.exe', ['-NoProfile', '-NonInteractive', '-Command',
                '(Get-Item -LiteralPath .\\inpx-web.exe).VersionInfo | Select-Object FileVersion,ProductVersion,ProductName,' +
                'FileDescription,OriginalFilename,CompanyName,IsPreRelease,FileMajorPart,FileMinorPart,FileBuildPart,FilePrivatePart | ConvertTo-Json -Compress',
            ], options));
            assert.equal(info.FileVersion, version);
            assert.equal(info.ProductVersion, version);
            assert.equal(info.ProductName, 'inpx-web');
            assert.equal(info.CompanyName, 'AceAsket');
            assert.equal(info.IsPreRelease, version.includes('-rc.'));
            assert.match(info.FileDescription, /inpx-web/);
            assert.equal(info.OriginalFilename, 'inpx-web.exe');
            const parts = version.match(/\d+/g).map(Number);
            assert.deepEqual([info.FileMajorPart, info.FileMinorPart, info.FileBuildPart, info.FilePrivatePart],
                [parts[0],parts[1],parts[2],parts[3] || 0]);
        }
        assert.equal(execFileSync(exe, ['--version'], options).trim(), 'inpx-web v'+version);
        assert.match(execFileSync(exe, ['--help'], options), /OPDS[\s\S]*--inpx=/);
        const first = spawnSync(exe, [], options);
        if (first.error) throw first.error;
        assert.equal(first.status, 1, first.stderr);
        assert(first.stderr.includes('inpx-web v'+version), first.stderr);
        assert.match(first.stderr, /OPDS[\s\S]*\.inpx[\s\S]*--lib-dir=[\s\S]*--inpx=[\s\S]*--help/);
        assert(first.stderr.includes(dir), first.stderr);
        console.log('ok packaged application version, help and empty first start');
    } finally { await fs.remove(dir); }
}

// Run the actual launcher: --version exits before portable paths are processed.
async function checkWindowsPortable(directory) {
    const {fixture, waitFor} = require('./rust-events-tests');
    const {unusedPort} = require('./binary-smoke-test');
    const library = path.join(path.dirname(directory), 'LibFlib');
    await fixture(library, 1);
    const port = await unusedPort();
    const command = 'start-portable.cmd --host=127.0.0.1 --port=' + port +
        ' --temp-dir="Временные файлы" --lib-dir="%TEST_LIBRARY%" --inpx="%TEST_LIBRARY%\\events.inpx"';
    const child = spawn(process.env.ComSpec || 'cmd.exe', ['/d','/v:off','/c',command], {
        cwd:directory, windowsVerbatimArguments:true, windowsHide:true, stdio:['ignore','pipe','pipe'],
        env:{...process.env, TEST_LIBRARY:library, INPX_ADMIN_PASSWORD:'portable-test-fixture'},
    });
    let output = '';
    for (const stream of [child.stdout,child.stderr]) stream.on('data',data=>{output=(output+data).slice(-2000);});
    const closed = new Promise(resolve=>child.once('close',resolve));
    child.once('error',error=>{output=error.message;});
    try {
        const ready = await waitFor(async()=>{
            if (child.exitCode !== null) throw Error(output);
            return fetch('http://127.0.0.1:'+port+'/ready',{signal:AbortSignal.timeout(1000)})
                .then(r=>r.json()).catch(()=>null);
        },r=>r?.ready && r.recsLoaded===2,'portable launcher did not index the test library',1000);
        assert.equal(ready.version,require('../package.json').version);
        const config = await fs.readJson(path.join(directory,'.inpx-web','config.json'));
        assert.equal(config.dataDir,'.inpx-web');
        assert.equal(config.libDir,path.join('..','LibFlib'));
        assert.equal(config.inpx,path.join('..','LibFlib','events.inpx'));
        assert((await fs.stat(path.join(directory,'Временные файлы'))).isDirectory());
        assert(!config.tempDir, 'Temporary CLI override was persisted');
        console.log('ok portable CMD with absolute library paths and relative --temp-dir');
    } finally {
        if (child.pid && child.exitCode === null && child.signalCode === null) {
            const taskkill = path.join(process.env.SystemRoot,'System32','taskkill.exe');
            try {
                await promisify(execFile)(taskkill,['/pid',String(child.pid),'/t','/f'],{windowsHide:true,timeout:5000});
            } catch (error) {
                // The launcher may have exited before taskkill reached it.
                // Keep the original assertion and let pending close events run.
                if (child.exitCode === null && child.signalCode === null) {
                    console.warn('Portable launcher cleanup:',error.message);
                    child.kill();
                }
            }
        }
        await closed;
    }
}

async function main() {
    const [target, archive, ...options] = process.argv.slice(2);
    const converters = !options.includes('--application-only');
    const rust = options.includes('--rust');
    const names = executableNames(target, converters);
    await checkArchivePermissions(archive, target, converters, rust);
    const portable = rust && isWindows(target) && process.platform === 'win32';
    const root = await fs.realpath(await fs.mkdtemp(path.join(os.tmpdir(),portable ? 'Мои книги ' : 'inpx-release-extracted-')));
    const directory = portable ? path.join(root,'inpx-web') : root;
    try {
        await extractArchive(archive, directory);
        if (rust) await checkFirstRun(path.join(directory, names[0]));
        if (portable) await checkWindowsPortable(directory);
        const bundledDjxl = target === 'linux' || target === 'linux-arm64';
        if (bundledDjxl) {
            const djxl = path.join(directory, 'bin', 'djxl');
            assert.equal((await fs.stat(djxl)).mode & 0o7777, 0o755);
            await fs.access(path.join(directory, 'bin', 'djxl-licenses', 'LICENSE.jpeg-xl'));
            execFileSync(djxl, ['--version'], {stdio:'inherit'});
        }
        if (target.startsWith('linux')) {
            const programs = rust ? (experimentalTargets.includes(target) ? names : [names[0]])
                : ['server','catalog','reader'].map(program => rustProgramEntry(target,program));
            for (const name of programs) {
                const binary = path.join(directory,name);
                if (!rust && !await fs.pathExists(binary)) continue;
                const elf = execFileSync('readelf',['-lWd',binary],{encoding:'utf8',env:{...process.env,LC_ALL:'C'}});
                assert.doesNotMatch(elf,/\bINTERP\b|\(NEEDED\)/, `${name} must run without the host's ELF loader and shared libraries`);
            }
        }
        if (!rust) {
            const authState = path.join(directory, 'bin', require('../server/core/RustAuthState').fileName);
            assert(WebAssembly.validate(await fs.readFile(authState)), 'Release must include a valid Rust authentication module');
        }
        for (const name of names) {
            if (!isWindows(target))
                assert.equal((await fs.stat(path.join(directory, name))).mode & 0o7777, 0o755, `Extracted mode: ${name}`);
        }
        const run = (script, args) => execFileSync(process.execPath, [path.join(__dirname, script), ...args], {stdio:'inherit', windowsHide:true});
        run('binary-smoke-test.js', [path.join(directory, names[0]), ...(!converters ? ['--allow-missing-native-jxl'] : []),
            ...(rust && bundledDjxl ? ['--bundled-djxl'] : []),
            ...(rust ? ['--rust'] : []), ...(rust && converters ? ['--require-converters'] : [])]);
        if (converters) {
            if (rust) run('rust-standalone-tests.js', [path.join(directory, names[0]), '--scan-covers-only']);
            run('standalone-pdf-test.js', [directory, ...(rust ? [] : ['--node'])]);
            run('fb2cng-integration-tests.js', ['--fbc', path.join(directory, names[1])]);
            run('mobi-integration-tests.js', ['--fbc', path.join(directory, names[1]), '--kindling', path.join(directory, names[2])]);
        }
        console.log(`Release ZIP: stored/extracted permissions and real application${converters ? '/EPUB/MOBI' : ''} passed (${target})`);
    } finally { await fs.remove(root); }
}

module.exports = {checkArchivePermissions, checkFirstRun, extractArchive};
if (require.main === module) main().catch(error => {console.error(error); process.exitCode = 1;});
