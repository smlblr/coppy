// Another KWin action that wants Coppy's default key (TASK-5.2.3).
registerShortcut("coppy-check-holder", "Check holder", "Alt+V", function () {
    callDBus("org.example.CoppyWatch", "/", "org.example.CoppyWatch1", "Report", JSON.stringify({event: "holder"}));
});
