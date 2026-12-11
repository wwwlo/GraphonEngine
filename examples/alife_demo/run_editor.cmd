@echo off
setlocal
pushd "%~dp0..\.."
set "GRAPHON_PROJECT=examples/alife_demo/project.gproj"
set "GRAPHON_SCENE=assets/scenes/alife_demo.ges"
if not exist "target\debug\graphon_app.exe" (
  echo Build graphon_app Debug first.
  popd
  exit /b 1
)
start "" "target\debug\graphon_app.exe"
popd
