import type { HostState } from "./model";

const isIpv6 = (address: string) => address.includes(":");
const isLinkLocal = (address: string) => /^fe[89ab][0-9a-f]:/i.test(address);

/** The addresses Moonlight can use right now, as host:port. */
export function moonlightAddresses(state: HostState): string[] {
  const n = state.network;
  const endpoint = (address: string) =>
    `${isIpv6(address) ? `[${address}]` : address}:${n.active.base}`;
  const addresses = n.interfaces.filter((i) =>
    n.active.bind === "0.0.0.0"
      ? !isIpv6(i.address) && !i.address.startsWith("127.")
      : n.active.bind === "::"
        ? isIpv6(i.address) && i.address !== "::1" && !isLinkLocal(i.address)
        : n.active.bind === i.address,
  );
  const list = addresses.map((i) => endpoint(i.address));
  return list.length ? list : [endpoint(isIpv6(n.active.bind) ? "::1" : "127.0.0.1")];
}

/** The plain address without the default port, for reading aloud. */
export function shortAddress(endpoint: string, base: number) {
  return base === 47989 ? endpoint.replace(/:47989$/, "") : endpoint;
}

export function deviceName(state: HostState, id: string | undefined) {
  if (!id) return "Moonlight";
  return state.profiles?.[id]?.name?.trim() || "Moonlight · " + id.slice(0, 8);
}
