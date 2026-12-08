@echo off
rem g070.cmd t4|ng [HEAD_EXE] [force]: the release gate's CLI rows on one box. TWO arms:
rem   v063 = C:\rig\bins\063\cap-cli.exe (the shipped CLI)   head = C:\rig\bins\head\bin\cap.exe (the frozen head)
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
python xbench.py run --out %O%\s60 %R% --scenes scroll,motion --fps 60 --reps 4 --duration 15 --warmup 3 --validate
python xbench.py run --out %O%\s30 %R% --scenes motion --fps 30 --reps 2 --duration 15 --warmup 3 --validate
python xbench.py run --out %O%\still %R% --scenes still --fps 60 --reps 4 --duration 15 --warmup 3 --validate
python xbench.py run --out %O%\inst %R% --scenes motion --fps 30 --cap-mode instant --cap-default-fps --reps 2 --duration 15 --warmup 3 --validate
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

echo R2 start %TIME%
python mkproj.py %P%\p60.cap %V063% 60
set A=--arm v063=%V063% --arm head=%HEAD%
python exptime7.py %O%\exp10 %A% --proj p10=%P%\p10.cap --kinds default,fixed --reps 4
python exptime7.py %O%\exp60 %A% --proj p60=%P%\p60.cap --kinds fixed --reps 2
python mkdeco.py %P%\p10.cap %P%\deco10.cap > %O%\deco.txt
python exptime7.py %O%\deco %A% --proj deco10=%P%\deco10.cap --kinds p1080 --reps 2
python mkdamage.py %P%\p10.cap %P%\dmg10.cap > %O%\damage.txt
python exptime7.py %O%\a4 %A% --proj dmg10=%P%\dmg10.cap --kinds default,ffmpeg --reps 1
echo R2 motion start %TIME%
python mkmotion.py %P%\motion.cap %V063% C:\rig\x %P% v063 head > %O%\mkmotion.txt 2>&1
python exptime7.py %O%\oldzoom %A% --proj old=%P%\old.cap --kinds p1080 --reps 4
if not "%1"=="ng" python exptime7.py %O%\a3new %A% --proj new=%P%\new-{side}.cap --kinds p1080,p4k --reps 4
if "%1"=="ng" python exptime7.py %O%\a3new %A% --proj new=%P%\new-{side}.cap --kinds p1080 --reps 4
if "%1"=="ng" python exptime7.py %O%\a3new4k %A% --proj new=%P%\new-{side}.cap --kinds p4k --reps 2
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
if "%1"=="ng" python exptime7.py %O%\r6 %A% --proj p3=%P%\p3.cap --kinds fixed --reps 20
if "%1"=="ng" (echo done > %O%\r6.done) else (echo skipped, no-GPU box only > %O%\r6.done)
echo done > %O%\all.done
echo G070_DONE %TIME%
