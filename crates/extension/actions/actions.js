// The service worker of "ssoxy actions": the DevTools relay, then the ssoxy extension's own
// background.js, unchanged. The relay goes first to ride on the port background.js opens.
importScripts("relay.js", "background.js");
