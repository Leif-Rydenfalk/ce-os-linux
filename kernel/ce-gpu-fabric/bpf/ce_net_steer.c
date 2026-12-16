/*
 * [neon] ce_net_steer.c — ce-os Kernel eBPF Work-Dispatch & GPU Fabric Steering Program
 * author: neon
 *
 * Tags and steers ce-vgpu-v1 / ce-scale GPU work-dispatch flows directly in the Linux
 * kernel via cgroup_skb/egress + XDP:
 *   1. Priority QoS DSCP tagging (EF 0x2e / TOS 0xb8) on ce-vgpu-v1 TCP port 7840
 *      so GPU kernel dispatch & lease frames preempt bulk traffic over ce-scale.
 *   2. BPF hash map `ce_cap_sessions` keyed by 64-bit capability session IDs derived
 *      from verified Ed25519 ce-cap tokens (`cap_session_bpf_key` in src/cap.rs).
 *   3. Per-CPU telemetry counters (`ce_steer_stats`) for steered packets, QoS-marked
 *      frames, and dropped unauthorized ingress frames when strict mode is enabled.
 */

#include <linux/bpf.h>
#include <linux/if_ether.h>
#include <linux/in.h>
#include <linux/ip.h>
#include <linux/tcp.h>
#include <linux/types.h>

#ifndef SEC
#define SEC(NAME) __attribute__((section(NAME), used))
#endif

#ifndef __uint
#define __uint(name, val) int (*name)[val]
#endif
#ifndef __type
#define __type(name, val) typeof(val) *name
#endif

#define CE_VGPU_PORT       7840
#define CE_DSCP_EF_TOS     0xb8 /* DSCP 46 (Expedited Forwarding) << 2 */
#define CE_STAT_STEERED    0
#define CE_STAT_QOS_MARKED 1
#define CE_STAT_DROPPED    2
#define CE_CFG_STRICT_MODE 0

static void *(*bpf_map_lookup_elem)(void *map, const void *key) = (void *)1;
static __u64 (*bpf_ktime_get_ns)(void) = (void *)5;
static int (*bpf_l3_csum_replace)(struct __sk_buff *skb, __u32 offset, __u64 from, __u64 to,
                                  __u64 flags) = (void *)10;
static int (*bpf_skb_store_bytes)(struct __sk_buff *skb, __u32 offset, const void *from,
                                  __u32 len, __u64 flags) = (void *)9;

struct ce_steer_policy {
    __u8  dscp;
    __u8  allow_dispatch;
    __u16 target_port;
    __u32 peer_ipv4;
    __u64 expires_ns;
};

struct ce_steer_counter {
    __u64 packets;
    __u64 bytes;
};

/* Pinned at /sys/fs/bpf/ce_gpu_fabric/ce_cap_sessions */
struct {
    __uint(type, BPF_MAP_TYPE_HASH);
    __uint(max_entries, 4096);
    __type(key, __u64);
    __type(value, struct ce_steer_policy);
} ce_cap_sessions SEC(".maps");

/* Runtime configuration: key 0 = strict_mode (0 = tag-only, 1 = drop unmapped XDP) */
struct {
    __uint(type, BPF_MAP_TYPE_ARRAY);
    __uint(max_entries, 4);
    __type(key, __u32);
    __type(value, __u32);
} ce_steer_config SEC(".maps");

/* Per-CPU telemetry counters */
struct {
    __uint(type, BPF_MAP_TYPE_PERCPU_ARRAY);
    __uint(max_entries, 4);
    __type(key, __u32);
    __type(value, struct ce_steer_counter);
} ce_steer_stats SEC(".maps");

static __always_inline __u16 ce_htons(__u16 v) {
    return (__u16)((v << 8) | (v >> 8));
}

static __always_inline void bump_stat(__u32 idx, __u64 bytes) {
    struct ce_steer_counter *c = bpf_map_lookup_elem(&ce_steer_stats, &idx);
    if (c) {
        c->packets += 1;
        c->bytes += bytes;
    }
}

/*
 * cgroup_skb/egress hook attached to /sys/fs/cgroup/ce-cells.slice:
 * Marks outgoing ce-vgpu-v1 (port 7840) packets with DSCP EF + skb priority for
 * deterministic low-latency scheduling across ce-scale links.
 */
SEC("cgroup_skb/egress")
int ce_net_cgroup_egress(struct __sk_buff *skb) {
    void *data = (void *)(long)skb->data;
    void *data_end = (void *)(long)skb->data_end;

    struct iphdr *ip = data;
    if ((void *)(ip + 1) > data_end)
        return 1;
    if (ip->version != 4 || ip->protocol != IPPROTO_TCP)
        return 1;

    __u32 ip_hdr_len = (__u32)ip->ihl * 4;
    if (ip_hdr_len < sizeof(*ip))
        return 1;

    struct tcphdr *tcp = (void *)((__u8 *)ip + ip_hdr_len);
    if ((void *)(tcp + 1) > data_end)
        return 1;

    __u16 dport = ce_htons(tcp->dest);
    __u16 sport = ce_htons(tcp->source);
    if (dport != CE_VGPU_PORT && sport != CE_VGPU_PORT)
        return 1;

    /* Mark kernel qdisc priority and IPv4 DSCP EF */
    skb->priority = 6;
    __u8 old_tos = ip->tos;
    __u8 new_tos = (old_tos & 0x03) | CE_DSCP_EF_TOS;
    if (old_tos != new_tos) {
        __u32 tos_off = __builtin_offsetof(struct iphdr, tos);
        __u32 csum_off = __builtin_offsetof(struct iphdr, check);
        bpf_l3_csum_replace(skb, csum_off, old_tos, new_tos, 2);
        bpf_skb_store_bytes(skb, tos_off, &new_tos, sizeof(new_tos), 0);
        bump_stat(CE_STAT_QOS_MARKED, skb->len);
    }

    bump_stat(CE_STAT_STEERED, skb->len);
    return 1;
}

/*
 * XDP ingress filter for ce-scale / ce0 interface:
 * Inspects incoming ce-vgpu-v1 traffic and enforces optional strict capability-session
 * policy map lookup (zero ambient trust at NIC ingress when strict_mode=1).
 */
SEC("xdp")
int ce_net_xdp_steer(struct xdp_md *ctx) {
    void *data = (void *)(long)ctx->data;
    void *data_end = (void *)(long)ctx->data_end;

    struct ethhdr *eth = data;
    if ((void *)(eth + 1) > data_end)
        return XDP_PASS;
    if (eth->h_proto != ce_htons(ETH_P_IP))
        return XDP_PASS;

    struct iphdr *ip = (void *)(eth + 1);
    if ((void *)(ip + 1) > data_end)
        return XDP_PASS;
    if (ip->protocol != IPPROTO_TCP)
        return XDP_PASS;

    __u32 ip_hdr_len = (__u32)ip->ihl * 4;
    if (ip_hdr_len < sizeof(*ip))
        return XDP_PASS;

    struct tcphdr *tcp = (void *)((__u8 *)ip + ip_hdr_len);
    if ((void *)(tcp + 1) > data_end)
        return XDP_PASS;

    if (ce_htons(tcp->dest) != CE_VGPU_PORT)
        return XDP_PASS;

    __u64 pkt_len = (__u64)((__u8 *)data_end - (__u8 *)data);
    bump_stat(CE_STAT_STEERED, pkt_len);

    __u32 cfg_key = CE_CFG_STRICT_MODE;
    __u32 *strict = bpf_map_lookup_elem(&ce_steer_config, &cfg_key);
    if (strict && *strict == 1) {
        /* Look up flow session key derived from source IPv4 + dest port */
        __u64 flow_key = ((__u64)ip->saddr << 32) | (__u64)CE_VGPU_PORT;
        struct ce_steer_policy *pol = bpf_map_lookup_elem(&ce_cap_sessions, &flow_key);
        __u64 now_ns = bpf_ktime_get_ns();
        if (!pol || !pol->allow_dispatch || (pol->expires_ns > 0 && now_ns > pol->expires_ns)) {
            bump_stat(CE_STAT_DROPPED, pkt_len);
            return XDP_DROP;
        }
    }

    return XDP_PASS;
}

char LICENSE[] SEC("license") = "Dual MIT/GPL";
char AUTHOR[] SEC("ce_author") = "neon";
