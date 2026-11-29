/// EVENT_HANDOFF
pub const EVENT_HANDOFF: &[u32] = &[
    0xe3a00000, // mov	r0, #0
    0xe3a01000, // mov	r1, #0
    0xef000017, // svc	#0x17
    0xe1a05001, // mov	r5, r1
    0xe3a00038, // mov	r0, #56
    0xe28f102c, // add	r1, pc, #44
    0xe1a02005, // mov	r2, r5
    0xe3a03603, // mov	r3, #3145728
    0xe3a04000, // mov	r4, #0
    0xef000008, // svc	#0x8
    0xe3e02000, // mvn	r2, #0
    0xe3e03000, // mvn	r3, #0
    0xe1a00005, // mov	r0, r5
    0xef000024, // svc	#0x24
    0xe1a07000, // mov	r7, r0
    0xe3a04602, // mov	r4, #2097152
    0xe5948000, // ldr	r8, [r4]
    0xef000003, // svc	#0x3
    0xe3a04602, // mov	r4, #2097152
    0xe3a01077, // mov	r1, #119
    0xe5841000, // str	r1, [r4]
    0xef000018, // svc	#0x18
    0xef000009, // svc	#0x9
];

/// PRIORITIES
pub const PRIORITIES: &[u32] = &[
    0xe3a00010, // mov	r0, #16
    0xe28f104c, // add	r1, pc, #76
    0xe3a02000, // mov	r2, #0
    0xe3a03603, // mov	r3, #3145728
    0xe3a04000, // mov	r4, #0
    0xef000008, // svc	#0x8
    0xe3a04602, // mov	r4, #2097152
    0xe5945000, // ldr	r5, [r4]
    0xe3a0003f, // mov	r0, #63
    0xe28f103c, // add	r1, pc, #60
    0xe3a02000, // mov	r2, #0
    0xe3a03831, // mov	r3, #3211264
    0xe3a04000, // mov	r4, #0
    0xef000008, // svc	#0x8
    0xe3a04602, // mov	r4, #2097152
    0xe5946004, // ldr	r6, [r4, #0x4]
    0xe3a00601, // mov	r0, #1048576
    0xe3a01000, // mov	r1, #0
    0xef00000a, // svc	#0xa
    0xe3a04602, // mov	r4, #2097152
    0xe5947004, // ldr	r7, [r4, #0x4]
    0xef000003, // svc	#0x3
    0xe3a04602, // mov	r4, #2097152
    0xe3a01001, // mov	r1, #1
    0xe5841000, // str	r1, [r4]
    0xef000009, // svc	#0x9
    0xe3a04602, // mov	r4, #2097152
    0xe3a01001, // mov	r1, #1
    0xe5841004, // str	r1, [r4, #0x4]
    0xef000009, // svc	#0x9
];

/// MUTEX
pub const MUTEX: &[u32] = &[
    0xe3a00000, // mov	r0, #0
    0xe3a01001, // mov	r1, #1
    0xef000013, // svc	#0x13
    0xe1a05001, // mov	r5, r1
    0xe3a00010, // mov	r0, #16
    0xe28f102c, // add	r1, pc, #44
    0xe1a02005, // mov	r2, r5
    0xe3a03603, // mov	r3, #3145728
    0xe3a04000, // mov	r4, #0
    0xef000008, // svc	#0x8
    0xe3a04602, // mov	r4, #2097152
    0xe5946000, // ldr	r6, [r4]
    0xe1a00005, // mov	r0, r5
    0xef000014, // svc	#0x14
    0xe1a08000, // mov	r8, r0
    0xe3a04602, // mov	r4, #2097152
    0xe5947000, // ldr	r7, [r4]
    0xef000003, // svc	#0x3
    0xe3e02000, // mvn	r2, #0
    0xe3e03000, // mvn	r3, #0
    0xef000024, // svc	#0x24
    0xe3a04602, // mov	r4, #2097152
    0xe3a010aa, // mov	r1, #170
    0xe5841000, // str	r1, [r4]
    0xef000009, // svc	#0x9
];

/// ARBITER
pub const ARBITER: &[u32] = &[
    0xef000021, // svc	#0x21
    0xe1a05001, // mov	r5, r1
    0xe3a00010, // mov	r0, #16
    0xe28f103c, // add	r1, pc, #60
    0xe1a02005, // mov	r2, r5
    0xe3a03603, // mov	r3, #3145728
    0xe3a04000, // mov	r4, #0
    0xef000008, // svc	#0x8
    0xe3a04602, // mov	r4, #2097152
    0xe5946004, // ldr	r6, [r4, #0x4]
    0xe3a01001, // mov	r1, #1
    0xe5841000, // str	r1, [r4]
    0xe1a00005, // mov	r0, r5
    0xe3a01602, // mov	r1, #2097152
    0xe3a02000, // mov	r2, #0
    0xe3a03001, // mov	r3, #1
    0xef000022, // svc	#0x22
    0xe3a04602, // mov	r4, #2097152
    0xe5947004, // ldr	r7, [r4, #0x4]
    0xef000003, // svc	#0x3
    0xe3e04000, // mvn	r4, #0
    0xe3e05000, // mvn	r5, #0
    0xe3a01602, // mov	r1, #2097152
    0xe3a02001, // mov	r2, #1
    0xe3a03001, // mov	r3, #1
    0xef000022, // svc	#0x22
    0xe3a04602, // mov	r4, #2097152
    0xe3a010bb, // mov	r1, #187
    0xe5841004, // str	r1, [r4, #0x4]
    0xef000009, // svc	#0x9
];

/// SLEEP_ORDER
pub const SLEEP_ORDER: &[u32] = &[
    0xe3a00030, // mov	r0, #48
    0xe28f1044, // add	r1, pc, #68
    0xe3a02000, // mov	r2, #0
    0xe3a03603, // mov	r3, #3145728
    0xe3a04000, // mov	r4, #0
    0xef000008, // svc	#0x8
    0xe3a00030, // mov	r0, #48
    0xe28f1040, // add	r1, pc, #64
    0xe3a02000, // mov	r2, #0
    0xe3a03831, // mov	r3, #3211264
    0xe3a04000, // mov	r4, #0
    0xef000008, // svc	#0x8
    0xe3a00605, // mov	r0, #5242880
    0xe3a01000, // mov	r1, #0
    0xef00000a, // svc	#0xa
    0xe3a04602, // mov	r4, #2097152
    0xe5945004, // ldr	r5, [r4, #0x4]
    0xe5946008, // ldr	r6, [r4, #0x8]
    0xe5947000, // ldr	r7, [r4]
    0xef000003, // svc	#0x3
    0xe3a00603, // mov	r0, #3145728
    0xe3a01000, // mov	r1, #0
    0xef00000a, // svc	#0xa
    0xe3a08058, // mov	r8, #88
    0xea000003, // b	0x74 <log>
    0xe3a00601, // mov	r0, #1048576
    0xe3a01000, // mov	r1, #0
    0xef00000a, // svc	#0xa
    0xe3a08059, // mov	r8, #89
    0xe3a04602, // mov	r4, #2097152
    0xe5941000, // ldr	r1, [r4]
    0xe0842101, // add	r2, r4, r1, lsl #2
    0xe5828004, // str	r8, [r2, #0x4]
    0xe2811001, // add	r1, r1, #1
    0xe5841000, // str	r1, [r4]
    0xef000009, // svc	#0x9
];

/// DEADLOCK
pub const DEADLOCK: &[u32] = &[
    0xe3a00000, // mov	r0, #0
    0xe3a01000, // mov	r1, #0
    0xef000017, // svc	#0x17
    0xe1a05001, // mov	r5, r1
    0xe3e02000, // mvn	r2, #0
    0xe3e03000, // mvn	r3, #0
    0xe1a00005, // mov	r0, r5
    0xef000024, // svc	#0x24
    0xef000003, // svc	#0x3
];

/// WAIT_N
pub const WAIT_N: &[u32] = &[
    0xe3a00000, // mov	r0, #0
    0xe3a01000, // mov	r1, #0
    0xef000017, // svc	#0x17
    0xe1a05001, // mov	r5, r1
    0xe3a00000, // mov	r0, #0
    0xe3a01000, // mov	r1, #0
    0xef000017, // svc	#0x17
    0xe1a06001, // mov	r6, r1
    0xe3a04602, // mov	r4, #2097152
    0xe5845010, // str	r5, [r4, #0x10]
    0xe5846014, // str	r6, [r4, #0x14]
    0xe3a00038, // mov	r0, #56
    0xe28f1054, // add	r1, pc, #84
    0xe1a02004, // mov	r2, r4
    0xe3a03603, // mov	r3, #3145728
    0xe3a04000, // mov	r4, #0
    0xef000008, // svc	#0x8
    0xe3e00000, // mvn	r0, #0
    0xe3a01602, // mov	r1, #2097152
    0xe2811010, // add	r1, r1, #16
    0xe3a02002, // mov	r2, #2
    0xe3a03000, // mov	r3, #0
    0xe3e04000, // mvn	r4, #0
    0xef000025, // svc	#0x25
    0xe1a07001, // mov	r7, r1
    0xe1a08000, // mov	r8, r0
    0xe3e00000, // mvn	r0, #0
    0xe3a01602, // mov	r1, #2097152
    0xe2811010, // add	r1, r1, #16
    0xe3a02002, // mov	r2, #2
    0xe3a03001, // mov	r3, #1
    0xe3e04000, // mvn	r4, #0
    0xef000025, // svc	#0x25
    0xe1a09000, // mov	r9, r0
    0xef000003, // svc	#0x3
    0xe1a04000, // mov	r4, r0
    0xe5940014, // ldr	r0, [r4, #0x14]
    0xef000018, // svc	#0x18
    0xe3a00601, // mov	r0, #1048576
    0xe3a01000, // mov	r1, #0
    0xef00000a, // svc	#0xa
    0xe5940010, // ldr	r0, [r4, #0x10]
    0xef000018, // svc	#0x18
    0xe5940014, // ldr	r0, [r4, #0x14]
    0xef000018, // svc	#0x18
    0xef000009, // svc	#0x9
];

/// THREAD_EXIT_WAIT
pub const THREAD_EXIT_WAIT: &[u32] = &[
    0xe3a00038, // mov	r0, #56
    0xe28f1030, // add	r1, pc, #48
    0xe3a02000, // mov	r2, #0
    0xe3a03603, // mov	r3, #3145728
    0xe3a04000, // mov	r4, #0
    0xef000008, // svc	#0x8
    0xe1a05001, // mov	r5, r1
    0xe3e02000, // mvn	r2, #0
    0xe3e03000, // mvn	r3, #0
    0xe1a00005, // mov	r0, r5
    0xef000024, // svc	#0x24
    0xe1a07000, // mov	r7, r0
    0xe3a04602, // mov	r4, #2097152
    0xe5948000, // ldr	r8, [r4]
    0xef000003, // svc	#0x3
    0xe3a04602, // mov	r4, #2097152
    0xe3a01042, // mov	r1, #66
    0xe5841000, // str	r1, [r4]
    0xef000009, // svc	#0x9
];

/// SPIN
pub const SPIN: &[u32] = &[
    0xe3a00030, // mov	r0, #48
    0xe28f1020, // add	r1, pc, #32
    0xe3a02000, // mov	r2, #0
    0xe3a03603, // mov	r3, #3145728
    0xe3a04000, // mov	r4, #0
    0xef000008, // svc	#0x8
    0xe3a04602, // mov	r4, #2097152
    0xe5941000, // ldr	r1, [r4]
    0xe3510000, // cmp	r1, #0
    0x0afffffc, // beq	0x1c <spin>
    0xef000003, // svc	#0x3
    0xe3a04602, // mov	r4, #2097152
    0xe3a01001, // mov	r1, #1
    0xe5841000, // str	r1, [r4]
    0xef000009, // svc	#0x9
];

/// ATOMICS
pub const ATOMICS: &[u32] = &[
    0xe3a00030, // mov	r0, #48
    0xe28f1050, // add	r1, pc, #80
    0xe3a02000, // mov	r2, #0
    0xe3a03603, // mov	r3, #3145728
    0xe3a04000, // mov	r4, #0
    0xef000008, // svc	#0x8
    0xe1a06001, // mov	r6, r1
    0xe3a04602, // mov	r4, #2097152
    0xe3a05ffa, // mov	r5, #1000
    0xe1941f9f, // ldrex	r1, [r4]
    0xe2811001, // add	r1, r1, #1
    0xe1842f91, // strex	r2, r1, [r4]
    0xe3520000, // cmp	r2, #0
    0x1afffffa, // bne	0x24 <m>
    0xe2555001, // subs	r5, r5, #1
    0x1afffff8, // bne	0x24 <m>
    0xe3e02000, // mvn	r2, #0
    0xe3e03000, // mvn	r3, #0
    0xe1a00006, // mov	r0, r6
    0xef000024, // svc	#0x24
    0xe3a04602, // mov	r4, #2097152
    0xe5948000, // ldr	r8, [r4]
    0xef000003, // svc	#0x3
    0xe3a04602, // mov	r4, #2097152
    0xe3a05ffa, // mov	r5, #1000
    0xe1941f9f, // ldrex	r1, [r4]
    0xe2811001, // add	r1, r1, #1
    0xe1842f91, // strex	r2, r1, [r4]
    0xe3520000, // cmp	r2, #0
    0x1afffffa, // bne	0x64 <c>
    0xe2555001, // subs	r5, r5, #1
    0x1afffff8, // bne	0x64 <c>
    0xef000009, // svc	#0x9
];
