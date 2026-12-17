@echo off
rem The freeflow command (setup, doctor, run, ...) with the installed Python.
rem -I: isolated, so nothing of the user's own Python is loaded.
"%~dp0..\brain\python\python.exe" -I -B -X utf8 -m freeflow.cli %*
