/// SUM_LOOP
pub const SUM_LOOP: &[u32] = &[
    0xe3a00000, // mov	r0, #0
    0xe3a0100a, // mov	r1, #10
    0xe0800001, // add	r0, r0, r1
    0xe2511001, // subs	r1, r1, #1
    0x1afffffc, // bne	0x8 <loop>
    0xef000001, // svc	#0x1
];

/// SHIFTS
pub const SHIFTS: &[u32] = &[
    0xe3a000ff, // mov	r0, #255
    0xe1a01400, // lsl	r1, r0, #8
    0xe1812000, // orr	r2, r1, r0
    0xe1a03222, // lsr	r3, r2, #4
    0xe3e04000, // mvn	r4, #0
    0xe1a05244, // asr	r5, r4, #4
    0xe1a06462, // ror	r6, r2, #8
    0xe3a07001, // mov	r7, #1
    0xe3a08004, // mov	r8, #4
    0xe1a09817, // lsl	r9, r7, r8
    0xef000000, // svc	#0x0
];

/// MEMORY
pub const MEMORY: &[u32] = &[
    0xe3a00c01, // mov	r0, #256
    0xe3a01012, // mov	r1, #18
    0xe5801000, // str	r1, [r0]
    0xe5c01004, // strb	r1, [r0, #0x4]
    0xe5902000, // ldr	r2, [r0]
    0xe5d03004, // ldrb	r3, [r0, #0x4]
    0xe3a06034, // mov	r6, #52
    0xe3866c12, // orr	r6, r6, #4608
    0xe1c060bc, // strh	r6, [r0, #12]
    0xe1d070bc, // ldrh	r7, [r0, #12]
    0xe3a09080, // mov	r9, #128
    0xe5c09010, // strb	r9, [r0, #0x10]
    0xe1d0a1d0, // ldrsb	r10, [r0, #16]
    0xe5b04008, // ldr	r4, [r0, #0x8]!
    0xe4905004, // ldr	r5, [r0], #4
    0xef000000, // svc	#0x0
];

/// STACK
pub const STACK: &[u32] = &[
    0xe3a0dc02, // mov	sp, #512
    0xe3a04004, // mov	r4, #4
    0xe3a05005, // mov	r5, #5
    0xe92d4030, // push	{r4, r5, lr}
    0xe3a04000, // mov	r4, #0
    0xe3a05000, // mov	r5, #0
    0xe8bd4030, // pop	{r4, r5, lr}
    0xef000000, // svc	#0x0
];

/// CALL
pub const CALL: &[u32] = &[
    0xebfffffe, // bl	0x0 <.text>
    0xef000002, // svc	#0x2
    0xe3a00007, // mov	r0, #7
    0xe12fff1e, // bx	lr
];

/// MULTIPLY
pub const MULTIPLY: &[u32] = &[
    0xe3a00007, // mov	r0, #7
    0xe3a01006, // mov	r1, #6
    0xe0020190, // mul	r2, r0, r1
    0xe0232190, // mla	r3, r0, r1, r2
    0xe3e04000, // mvn	r4, #0
    0xe3a05002, // mov	r5, #2
    0xe0876594, // umull	r6, r7, r4, r5
    0xe0c98594, // smull	r8, r9, r4, r5
    0xef000000, // svc	#0x0
];

/// CONDITIONS
pub const CONDITIONS: &[u32] = &[
    0xe3a00005, // mov	r0, #5
    0xe3500005, // cmp	r0, #5
    0x03a01001, // moveq	r1, #1
    0x13a01002, // movne	r1, #2
    0xe3500006, // cmp	r0, #6
    0xb3a02001, // movlt	r2, #1
    0xa3a02002, // movge	r2, #2
    0xef000000, // svc	#0x0
];

/// FLAGS
pub const FLAGS: &[u32] = &[
    0xe3e00000, // mvn	r0, #0
    0xe2901001, // adds	r1, r0, #1
    0xe3a03000, // mov	r3, #0
    0xe2a33000, // adc	r3, r3, #0
    0xe3e04102, // mvn	r4, #-2147483648
    0xe2945001, // adds	r5, r4, #1
    0xef000000, // svc	#0x0
];

/// CLZ
pub const CLZ: &[u32] = &[
    0xe3a00010, // mov	r0, #16
    0xe16f1f10, // clz	r1, r0
    0xef000000, // svc	#0x0
];
