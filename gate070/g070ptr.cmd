@echo off
rem g070ptr.cmd t4|ng EXPORT_REPS: the POINTER REHEARSAL (not a gate): 0.6.3 against the frozen head with the pointer
rem awake, moving by injected input, on one rig. Markers in C:\rig\out\reh-pointer:
rem   wake.txt + p0.done   step 0: one real relative mouse move, then the pointer state. Not awake = the job stops (exit 3).
rem   p1.done              step 1: recordings, scroll 60 and motion 60, 4 takes per build, the gate's s60 flags, the
rem                        pointer moving the same path in every take with one held click in the middle (XB_POINTER=1),
rem                        the other-process record on (XB_OTHERS=1); every take stores its cursor file's counts
rem   p2.done              step 2: fixtures recorded by the 0.6.3 CLI: motion.cap (one held click) and noclick.cap (no
rem                        button event); old.cap = motion + zooms, blur on; oldnb.cap = motion + zooms, blur off;
rem                        oldnbn.cap = noclick + zooms, blur off. fixtures.txt has each one's record line.
rem   p3.done              step 3: exports of the three by both builds, EXPORT_REPS repeats, with the fixture asserts
rem                        and the luma compare (keyframes, click windows)
rem   all.done
set PATH=C:\rig\ff;C:\Python312;%PATH%
cd /d C:\rig\x
set O=C:\rig\out\reh-pointer
set P=C:\rig\proj-rehptr
set V063=C:\rig\bins\063\cap-cli.exe
set HEAD=C:\rig\bins\head\bin\cap.exe
set REPS=%~2
if "%REPS%"=="" set REPS=2
mkdir %O% 2>nul
mkdir %P% 2>nul
echo G070PTR start %DATE% %TIME% box %1 export reps %REPS%
python setres.py 1920 1080 60

echo P0 wake %TIME%
python -I C:\rig\x\ptrin.py wake > %O%\wake.txt 2>&1
set WRC=%ERRORLEVEL%
type %O%\wake.txt
echo %WRC% > %O%\p0.done
if "%WRC%"=="0" goto p1
echo POINTER NOT AWAKE, nothing run %TIME%
echo pointer not awake > %O%\all.done
exit /b 3

:p1
echo P1 recordings %TIME%
set XB_POINTER=1
set XB_OTHERS=1
python xbench.py run --out %O%\s60 --recorder v063=cap:%V063% --recorder head=cap:%HEAD% --scenes scroll,motion --fps 60 --reps 4 --duration 15 --warmup 3 --validate
set XB_POINTER=
set XB_OTHERS=
python -I C:\rig\x\ptrin.py state >> %O%\wake.txt 2>&1
echo done > %O%\p1.done

echo P2 fixtures %TIME%
python -I C:\rig\x\mkptr.py record %V063% %P%\motion.cap one > %O%\fixtures.txt 2>&1
echo motion exit %ERRORLEVEL% >> %O%\fixtures.txt
python -I C:\rig\x\mkptr.py record %V063% %P%\noclick.cap none >> %O%\fixtures.txt 2>&1
echo noclick exit %ERRORLEVEL% >> %O%\fixtures.txt
python -I C:\rig\x\mkptr.py derive %P%\motion.cap %P%\old.cap >> %O%\fixtures.txt 2>&1
python -I C:\rig\x\mkptr.py derive %P%\motion.cap %P%\oldnb.cap --blur-off >> %O%\fixtures.txt 2>&1
python -I C:\rig\x\mkptr.py derive %P%\noclick.cap %P%\oldnbn.cap --blur-off >> %O%\fixtures.txt 2>&1
copy /Y %P%\motion.cap.fixture.json %O%\motion.fixture.json >nul
copy /Y %P%\noclick.cap.fixture.json %O%\noclick.fixture.json >nul
type %O%\fixtures.txt
echo done > %O%\p2.done

echo P3 exports %TIME%
python exptime7.py %O%\oldzoom --arm v063=%V063% --arm head=%HEAD% --proj old=%P%\old.cap --proj oldnb=%P%\oldnb.cap --proj oldnbn=%P%\oldnbn.cap --kinds p1080 --reps %REPS% --claim old=pointer+click+zoom --claim oldnb=pointer+oneclick+zoom --claim oldnbn=pointer+noclick+zoom
python -I C:\rig\x\ptrin.py state >> %O%\wake.txt 2>&1
echo done > %O%\p3.done
echo done > %O%\all.done
echo G070PTR_DONE %TIME%
