// Runs the compiler off the main thread, so a slow program never freezes the page.
const ready = (async () => {
  const response = await fetch("crusty.wasm");
  const { instance } = await WebAssembly.instantiate(await response.arrayBuffer(), {});
  return instance.exports;
})();

onmessage = async ({ data: { id, source } }) => {
  try {
    const wasm = await ready;
    for (const level of [0, 1, 2, 3]) {
      const request = new TextEncoder().encode(level + source);
      const pointer = wasm.request_buffer(request.length);
      new Uint8Array(wasm.memory.buffer, pointer, request.length).set(request);
      const length = wasm.run();
      const reply = new Uint8Array(wasm.memory.buffer, wasm.reply(), length);
      const result = JSON.parse(new TextDecoder().decode(reply));
      postMessage({ id, level, result });
      if (result.errors) return;
    }
  } catch (error) {
    postMessage({ id, failure: String(error) });
  }
};
