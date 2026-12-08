@echo off
rem g070.cmd t4|ng [HEAD_EXE] [force]: the release gate's CLI rows on one box. TWO arms:
rem   v063 = C:\rig\bins\063\cap-cli.exe (the shipped CLI)   head = C:\rig\bins\head\bin\cap.exe (the frozen head)
rem SECOND GATE form (12-09). New against the first gate (kept as g070-first-gate.cmd):
rem   PW pw.done  the pointer is woken by one real relative mouse move and its state printed (wake.txt); a pointer that
rem               is not showing with a handle stops the job (exit 4): a suppressed pointer records nothing at all
rem   R1          every recording take runs with the pointer moving by injected input on one fixed path and one held
rem               click in the middle (XB_POINTER=1), and with the other-process record (XB_OTHERS=1); each Studio take
rem               stores its cursor file's counts; scroll 60, motion 60 and Instant are 6 takes per build
rem   R7 r7.done  the named extra row on the no-GPU rig: motion 60, 6 takes per build, rotated order, one per-thread
rem               snapshot, other-process record
rem   R2          three old-project fixtures recorded by the 0.6.3 CLI with a moving pointer (mkptr.py): old = blur as
rem               saved + one held click, oldnb = blur off + one held click, oldnbn = blur off + no click; every export
rem               row states what its fixture holds (fixture.json) and a row whose fixture lacks its subject is NOT RUN;
rem               an export that does not exit within the limit is dumped, ended and reported as a hang
rem Rows, in this order, a marker file after each in C:\rig\out\g070:
rem   R0 r0.done  DLL and log check (r0.txt). A failed R0 stops the job (the rig is wrong) unless the third word is force.
rem   R1 r1.done  recordings, all with --validate
rem   R1b r1b.done  Instant with the microphone, sound against picture (t4 only)
rem   R2 r2.done  exports
rem   R3 r3.done  past-the-end exports (t4 only)
rem   R4 r4.done  stop loop, 150 stops per build, seed 1 (t4 only, last so it can be cut)
rem   R6 r6.done  exit-fault count, 20 exports per build of a 3 s project (ng only, last there)
rem   all.done    the job reached its end
rem Runs in the console session (box070.sh run). xbench and the mk scripts run from C:\rig\x without -I because
rem xbench imports its sibling analyze.py; box070.sh stage checks that no script there is named like a stdlib module.
set PATH=C:\rig\ff;C:\Python312;%PATH%
cd /d C:\rig\x
set O=C:\rig\out\g070
set P=C:\rig\proj070
set V063=C:\rig\bins\063\cap-cli.exe
set HEAD=C:\rig\bins\head\bin\cap.exe
if not "%~2"=="" set HEAD=%~2
rem fourth word = a tag for the folders (the rehearsal used -reh): out g070<tag>, projects proj070<tag>, stop loop sl070<tag>
set TAG=%~4
set O=C:\rig\out\g070%TAG%
set P=C:\rig\proj070%TAG%
set SL=C:\rig\sl070%TAG%
mkdir %O% 2>nul
mkdir %P% 2>nul
echo G070 start %DATE% %TIME% box %1 head %HEAD%
python setres.py 1920 1080 60
rem the export encoder of the no-GPU rig is the software one (the one-click fixture is judged by size there); an
rem export may take 15 minutes on the T4 and 30 on the no-GPU rig before it is dumped and ended
set SW=
set LIM=--limit 900
if "%1"=="ng" set SW=--sw-encoder
if "%1"=="ng" set LIM=--limit 1800

rem Windows' own crash dumps must be off, as in the first gate: the three LocalDumps keys printed into the job's log
powershell -NoProfile -Command "$b = 'HKLM:\SOFTWARE\Microsoft\Windows\Windows Error Reporting\LocalDumps'; foreach ($n in 'cap.exe', 'cap-cli.exe', 'cap-gpui.exe') { 'WER LocalDumps ' + $n + ': ' + $(if (Test-Path (Join-Path $b $n)) { 'PRESENT' } else { 'absent' }) }" > %O%\wer-keys.txt 2>&1
type %O%\wer-keys.txt
findstr /C:"PRESENT" %O%\wer-keys.txt >nul && (echo WER LocalDumps key PRESENT: rows not run %TIME% & echo wer keys present > %O%\all.done & exit /b 5)
echo PW start %TIME%
python -I C:\rig\x\ptrin.py wake > %O%\wake.txt 2>&1
set PWRC=%ERRORLEVEL%
type %O%\wake.txt
echo %PWRC% > %O%\pw.done
if "%PWRC%"=="0" goto r0
echo POINTER NOT AWAKE, rows not run %TIME%
echo pointer not awake > %O%\all.done
exit /b 4

:r0

echo R0 start %TIME%
python mkproj.py %P%\p10.cap %V063% 10
python -I C:\rig\x\r0check.py %1 %O% %V063% %HEAD% %P%\p10.cap
set R0RC=%ERRORLEVEL%
echo %R0RC% > %O%\r0.done
if "%R0RC%"=="0" goto r1
if "%~3"=="force" goto r1
echo R0 FAILED, rows not run %TIME%
echo r0 failed > %O%\all.done
exit /b 3

:r1
echo R1 start %TIME%
set R=--recorder v063=cap:%V063% --recorder head=cap:%HEAD%
set XB_POINTER=1
set XB_OTHERS=1
python xbench.py run --out %O%\s60 %R% --scenes scroll,motion --fps 60 --reps 6 --duration 15 --warmup 3 --validate
python xbench.py run --out %O%\s30 %R% --scenes motion --fps 30 --reps 2 --duration 15 --warmup 3 --validate
python xbench.py run --out %O%\still %R% --scenes still --fps 60 --reps 4 --duration 15 --warmup 3 --validate
python xbench.py run --out %O%\inst %R% --scenes motion --fps 30 --cap-mode instant --cap-default-fps --reps 6 --duration 15 --warmup 3 --validate
set XB_TARGET=window
python xbench.py run --out %O%\win %R% --scenes scroll --fps 60 --reps 2 --duration 15 --warmup 3 --validate
set XB_TARGET=
if "%1"=="t4" python xbench.py run --out %O%\av %R% --scenes scroll --fps 60 --reps 2 --duration 15 --warmup 3 --audio --mic "CABLE Output (VB-Audio Virtual Cable)" --plays --validate
echo done > %O%\r1.done

rem R1b (t4 only): Instant with the microphone, sound against picture per take (xbench av: the beep against its frame).
rem XB_NO_SYSAUDIO=1 keeps the beep but records the microphone only: Instant mixes microphone and system audio into
rem one track, and with both the beep would be in it twice. The Studio row above (av) has both tracks apart.
echo R1b start %TIME%
set XB_NO_SYSAUDIO=1
if "%1"=="t4" python xbench.py run --out %O%\instmic %R% --scenes motion --fps 30 --cap-mode instant --cap-default-fps --reps 6 --duration 15 --warmup 3 --audio --mic "CABLE Output (VB-Audio Virtual Cable)" --plays --validate
set XB_NO_SYSAUDIO=
if "%1"=="t4" (echo done > %O%\r1b.done) else (echo skipped, GPU box only > %O%\r1b.done)

rem R7 (ng only): the named extra row. Studio motion 60, the s60 flags, 6 takes per build, the order of the builds
rem rotated every take (XB_ROTATE=1), ONE per-thread CPU snapshot about 1 s before the take stops (XB_THREADS=1).
echo R7 start %TIME%
set XB_ROTATE=1
set XB_THREADS=1
if "%1"=="ng" python xbench.py run --out %O%\r7 %R% --scenes motion --fps 60 --reps 6 --duration 15 --warmup 3 --validate
set XB_ROTATE=
set XB_THREADS=
set XB_POINTER=
set XB_OTHERS=
python -I C:\rig\x\ptrin.py state > %O%\state-after-recordings.txt 2>&1
if "%1"=="ng" (echo done > %O%\r7.done) else (echo skipped, no-GPU box only > %O%\r7.done)

echo R2 start %TIME%
python mkproj.py %P%\p60.cap %V063% 60
set A=--arm v063=%V063% --arm head=%HEAD%
python exptime7.py %O%\exp10 %A% --proj p10=%P%\p10.cap --kinds default,fixed --reps 4 %SW% %LIM%
python exptime7.py %O%\exp60 %A% --proj p60=%P%\p60.cap --kinds fixed --reps 2 %SW% %LIM%
python mkdeco.py %P%\p10.cap %P%\deco10.cap > %O%\deco.txt
python exptime7.py %O%\deco %A% --proj deco10=%P%\deco10.cap --kinds p1080 --reps 2 --claim deco10=deco %SW% %LIM%
python mkdamage.py %P%\p10.cap %P%\dmg10.cap > %O%\damage.txt
python exptime7.py %O%\a4 %A% --proj dmg10=%P%\dmg10.cap --kinds default,ffmpeg --reps 1 %SW% %LIM%
echo R2 fixtures start %TIME%
rem The two pointer fixtures, recorded by the 0.6.3 CLI with the pointer awake and moving (every output file is
rem created once and never reopened: a text pull that reads a file the job wants to append to makes cmd skip a step).
python -I C:\rig\x\mkptr.py record %V063% %P%\motion.cap one > %O%\fx-1-motion.txt 2>&1
echo motion exit %ERRORLEVEL% > %O%\fx-2-motion-exit.txt
python -I C:\rig\x\mkptr.py record %V063% %P%\noclick.cap none > %O%\fx-3-noclick.txt 2>&1
echo noclick exit %ERRORLEVEL% > %O%\fx-4-noclick-exit.txt
rem mkmotion.py finds motion.cap and only derives: new-v063, new-head, old (blur as saved), oldnb (blur off)
python mkmotion.py %P%\motion.cap %V063% C:\rig\x %P% v063 head > %O%\mkmotion.txt 2>&1
python -I C:\rig\x\mkptr.py derive %P%\noclick.cap %P%\oldnbn.cap --blur-off > %O%\fx-5-oldnbn.txt 2>&1
copy /Y %P%\motion.cap.fixture.json %O%\motion.fixture.json >nul
copy /Y %P%\noclick.cap.fixture.json %O%\noclick.fixture.json >nul
echo R2 motion start %TIME%
python exptime7.py %O%\oldzoom %A% --proj old=%P%\old.cap --kinds p1080 --reps 4 --claim old=pointer+click+zoom %SW% %LIM%
python exptime7.py %O%\oldnbx %A% --proj oldnb=%P%\oldnb.cap --proj oldnbn=%P%\oldnbn.cap --kinds p1080 --reps 2 --claim oldnb=pointer+oneclick+zoom --claim oldnbn=pointer+noclick+zoom %SW% %LIM%
if not "%1"=="ng" python exptime7.py %O%\a3new %A% --proj new=%P%\new-{side}.cap --kinds p1080,p4k --reps 4 --claim new=pointer+zoom %LIM%
if "%1"=="ng" python exptime7.py %O%\a3new %A% --proj new=%P%\new-{side}.cap --kinds p1080 --reps 4 --claim new=pointer+zoom %LIM%
if "%1"=="ng" python exptime7.py %O%\a3new4k %A% --proj new=%P%\new-{side}.cap --kinds p4k --reps 2 --claim new=pointer+zoom %LIM%
echo done > %O%\r2.done

echo R3 start %TIME%
if "%1"=="t4" python -I C:\rig\x\r3past.py %O%\past C:\rig\fx070\fx v063=%V063% head=%HEAD%
if "%1"=="t4" (echo done > %O%\r3.done) else (echo skipped, GPU box only > %O%\r3.done)

echo R4 start %TIME%
if "%1"=="t4" python -I C:\rig\x\stoploop.py run --ref v063=%V063% --cand head=%HEAD% --out %SL% --stops 150 --seed 1 --ffprobe C:\rig\ff\ffprobe.exe
if "%1"=="t4" python -I C:\rig\x\stoploop.py read %SL% > %SL%\table.md
if "%1"=="t4" (echo done > %O%\r4.done) else (echo skipped, GPU box only > %O%\r4.done)

rem R6 (ng only, LAST: nothing it does can void a row before it): the exit-fault count. A 3 s project recorded with
rem the 0.6.3 CLI, then 20 exports per build, fixed kind, interleaved. The table counts exits with 0xC0000005 per
rem build, any other non-zero exit, and whether every output file is whole (the faulting runs included).
echo R6 start %TIME%
if "%1"=="ng" python mkproj.py %P%\p3.cap %V063% 3
if "%1"=="ng" python exptime7.py %O%\r6 %A% --proj p3=%P%\p3.cap --kinds fixed --reps 20 --limit 300
if "%1"=="ng" (echo done > %O%\r6.done) else (echo skipped, no-GPU box only > %O%\r6.done)
echo done > %O%\all.done
echo G070_DONE %TIME%
