import type { Hardware } from "./hardware";
import type { HostState } from "./model";

const isIpv6 = (address: string) => address.includes(":");
const isLinkLocal = (address: string) => /^fe[89ab][0-9a-f]:/i.test(address);

/** How far an address is from a device in the same home: the adapter of the default route is
    the nearest, tunnels and virtual networks are the farthest. The system lists adapters in an
    order of its own, and a VPN can stand first there. */
function distance(address: string, hardware: Hardware | null) {
  const adapter = hardware?.report.network.find((a) => a.addresses.includes(address));
  if (adapter?.kind === "vpn" || adapter?.kind === "virtual") return 2;
  return adapter?.default_route ? 0 : 1;
}

/** The addresses Moonlight can use right now, as host:port, the nearest first. */
export function moonlightAddresses(state: HostState, hardware: Hardware | null): string[] {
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
  addresses.sort((a, b) => distance(a.address, hardware) - distance(b.address, hardware));
  const list = addresses.map((i) => endpoint(i.address));
  return list.length ? list : [endpoint(isIpv6(n.active.bind) ? "::1" : "127.0.0.1")];
}

/** The plain address without the default port, for reading aloud. */
export function shortAddress(endpoint: string, base: number) {
  return base === 47989 ? endpoint.replace(/:47989$/, "") : endpoint;
}

export function deviceName(state: HostState, id: string | undefined) {
  if (!id) return "Moonlight";
  return state.profiles?.[id]?.name?.trim() || state.client_names?.[id] || "Moonlight · " + id.slice(0, 8);
}
