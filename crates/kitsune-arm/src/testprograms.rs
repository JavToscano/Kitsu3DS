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

/// EXTEND
pub const EXTEND: &[u32] = &[
    0xe3a0007f, // mov	r0, #127
    0xe3800cff, // orr	r0, r0, #65280
    0xe3800881, // orr	r0, r0, #8454144
    0xe3800102, // orr	r0, r0, #-2147483648
    0xe6af1070, // sxtb	r1, r0
    0xe6ef2470, // uxtb	r2, r0, ror #8
    0xe6af3470, // sxtb	r3, r0, ror #8
    0xe6bf4070, // sxth	r4, r0
    0xe6ff5870, // uxth	r5, r0, ror #16
    0xe3a06010, // mov	r6, #16
    0xe6a67070, // sxtab	r7, r6, r0
    0xe6f68870, // uxtah	r8, r6, r0, ror #16
    0xe6cf9070, // uxtb16	r9, r0
    0xe68fa070, // sxtb16	r10, r0
    0xef000000, // svc	#0x0
];

/// REV
pub const REV: &[u32] = &[
    0xe3a00012, // mov	r0, #18
    0xe3800b0d, // orr	r0, r0, #13312
    0xe3800856, // orr	r0, r0, #5636096
    0xe380031e, // orr	r0, r0, #2013265920
    0xe6bf1f30, // rev	r1, r0
    0xe6bf2fb0, // rev16	r2, r0
    0xe3a03080, // mov	r3, #128
    0xe6ff4fb3, // revsh	r4, r3
    0xef000000, // svc	#0x0
];

/// PKH
pub const PKH: &[u32] = &[
    0xe3a00022, // mov	r0, #34
    0xe3800c22, // orr	r0, r0, #8704
    0xe3800811, // orr	r0, r0, #1114112
    0xe3800411, // orr	r0, r0, #285212672
    0xe3a01044, // mov	r1, #68
    0xe3811b11, // orr	r1, r1, #17408
    0xe3811833, // orr	r1, r1, #3342336
    0xe3811433, // orr	r1, r1, #855638016
    0xe6802811, // pkhbt	r2, r0, r1, lsl #16
    0xe6803851, // pkhtb	r3, r0, r1, asr #16
    0xef000000, // svc	#0x0
];

/// SATURATE
pub const SATURATE: &[u32] = &[
    0xe3a00f4b, // mov	r0, #300
    0xe6e81010, // usat	r1, #0x8, r0
    0xe10f9000, // mrs	r9, apsr
    0xe3e03063, // mvn	r3, #99
    0xe6a74013, // ssat	r4, #0x8, r3
    0xe3a050c8, // mov	r5, #200
    0xe6a76015, // ssat	r6, #0x8, r5
    0xe6e87013, // usat	r7, #0x8, r3
    0xef000000, // svc	#0x0
];

/// DSP
pub const DSP: &[u32] = &[
    0xe3a000fe, // mov	r0, #254
    0xe3800cff, // orr	r0, r0, #65280
    0xe3800803, // orr	r0, r0, #196608
    0xe3a01007, // mov	r1, #7
    0xe3811805, // orr	r1, r1, #327680
    0xe1620180, // smulbb	r2, r0, r1
    0xe16301e0, // smultt	r3, r0, r1
    0xe16401c0, // smulbt	r4, r0, r1
    0xe3a05064, // mov	r5, #100
    0xe1065180, // smlabb	r6, r0, r1, r5
    0xe7075110, // smlad	r7, r0, r1, r5
    0xe708f150, // smusd	r8, r0, r1
    0xe3a09001, // mov	r9, #1
    0xe3a0c001, // mov	r12, #1
    0xe3e0a000, // mvn	r10, #0
    0xe3a0b002, // mov	r11, #2
    0xe049cb9a, // umaal	r12, r9, r10, r11
    0xef000000, // svc	#0x0
];

/// EXCLUSIVE
pub const EXCLUSIVE: &[u32] = &[
    0xe3a00c01, // mov	r0, #256
    0xe3a0102a, // mov	r1, #42
    0xe1902f9f, // ldrex	r2, [r0]
    0xe1803f91, // strex	r3, r1, [r0]
    0xe1804f91, // strex	r4, r1, [r0]
    0xe1905f9f, // ldrex	r5, [r0]
    0xf57ff01f, // clrex
    0xe1806f91, // strex	r6, r1, [r0]
    0xe1d07f9f, // ldrexb	r7, [r0]
    0xe1c08f91, // strexb	r8, r1, [r0]
    0xef000000, // svc	#0x0
];

/// SYSTEM
pub const SYSTEM: &[u32] = &[
    0xee1d0f70, // mrc	p15, #0x0, r0, c13, c0, #0x3
    0xee071fba, // mcr	p15, #0x0, r1, c7, c10, #0x5
    0xe3a0220f, // mov	r2, #-268435456
    0xe128f002, // msr	APSR_nzcvq, r2
    0xe10f3000, // mrs	r3, apsr
    0xef000000, // svc	#0x0
];

/// VFP_ARITH
pub const VFP_ARITH: &[u32] = &[
    0xe3a00101, // mov	r0, #1073741824
    0xee000a10, // vmov	s0, r0
    0xe3a01101, // mov	r1, #1073741824
    0xe3811501, // orr	r1, r1, #4194304
    0xee001a90, // vmov	s1, r1
    0xee301a20, // vadd.f32	s2, s0, s1
    0xee701ac0, // vsub.f32	s3, s1, s0
    0xee202a20, // vmul.f32	s4, s0, s1
    0xeec02a80, // vdiv.f32	s5, s1, s0
    0xeeb13a40, // vneg.f32	s6, s0
    0xeef03ac3, // vabs.f32	s7, s6
    0xeeb14ac2, // vsqrt.f32	s8, s4
    0xeef04a40, // vmov.f32	s9, s0
    0xee404a20, // vmla.f32	s9, s0, s1
    0xeeb05a61, // vmov.f32	s10, s3
    0xee005a60, // vmls.f32	s10, s0, s1
    0xee605a60, // vnmul.f32	s11, s0, s1
    0xeeb06a40, // vmov.f32	s12, s0
    0xee106a60, // vnmla.f32	s12, s0, s1
    0xeef06a40, // vmov.f32	s13, s0
    0xee506a20, // vnmls.f32	s13, s0, s1
    0xef000000, // svc	#0x0
];

/// VFP_MEMORY
pub const VFP_MEMORY: &[u32] = &[
    0xe3a00c01, // mov	r0, #256
    0xe3a01101, // mov	r1, #1073741824
    0xee001a10, // vmov	s0, r1
    0xed800a02, // vstr	s0, [r0, #8]
    0xedd00a02, // vldr	s1, [r0, #8]
    0xe3a02000, // mov	r2, #0
    0xe3a0343f, // mov	r3, #1056964608
    0xe383373e, // orr	r3, r3, #16252928
    0xec432b11, // vmov	d1, r2, r3
    0xe3a0dc02, // mov	sp, #512
    0xed2d1b02, // vpush	{d1}
    0xecbd2b02, // vpop	{d2}
    0xec800a02, // vstmia	r0, {s0, s1}
    0xecb04a02, // vldmia	r0!, {s8, s9}
    0xec576b12, // vmov	r6, r7, d2
    0xef000000, // svc	#0x0
];

/// VFP_DOUBLE
pub const VFP_DOUBLE: &[u32] = &[
    0xe3a02000, // mov	r2, #0
    0xe3a0343f, // mov	r3, #1056964608
    0xe383373e, // orr	r3, r3, #16252928
    0xec432b10, // vmov	d0, r2, r3
    0xeeb01b40, // vmov.f64	d1, d0
    0xee302b01, // vadd.f64	d2, d0, d1
    0xee223b02, // vmul.f64	d3, d2, d2
    0xeeb74bc3, // vcvt.f32.f64	s8, d3
    0xeeb77ac4, // vcvt.f64.f32	d7, s8
    0xec554b13, // vmov	r4, r5, d3
    0xeeb15bc3, // vsqrt.f64	d5, d3
    0xee836b00, // vdiv.f64	d6, d3, d0
    0xef000000, // svc	#0x0
];

/// VFP_COMPARE_CONVERT
pub const VFP_COMPARE_CONVERT: &[u32] = &[
    0xe3a00003, // mov	r0, #3
    0xee000a10, // vmov	s0, r0
    0xeef80ac0, // vcvt.f32.s32	s1, s0
    0xe3e02004, // mvn	r2, #4
    0xee012a10, // vmov	s2, r2
    0xeef81ac1, // vcvt.f32.s32	s3, s2
    0xeebd2ae1, // vcvt.s32.f32	s4, s3
    0xee125a10, // vmov	r5, s4
    0xeefc2ae1, // vcvt.u32.f32	s5, s3
    0xee126a90, // vmov	r6, s5
    0xeef40a61, // vcmp.f32	s1, s3
    0xeef1fa10, // vmrs	APSR_nzcv, fpscr
    0xe10f7000, // mrs	r7, apsr
    0xeef41a60, // vcmp.f32	s3, s1
    0xeef1fa10, // vmrs	APSR_nzcv, fpscr
    0xe10f8000, // mrs	r8, apsr
    0xeef40a60, // vcmp.f32	s1, s1
    0xeef1fa10, // vmrs	APSR_nzcv, fpscr
    0xe10f9000, // mrs	r9, apsr
    0xe3a01000, // mov	r1, #0
    0xee031a10, // vmov	s6, r1
    0xeec33a03, // vdiv.f32	s7, s6, s6
    0xeef43a63, // vcmp.f32	s7, s7
    0xeef1fa10, // vmrs	APSR_nzcv, fpscr
    0xe10fa000, // mrs	r10, apsr
    0xeef1ba10, // vmrs	r11, fpscr
    0xef000000, // svc	#0x0
];

/// PAR16
pub const PAR16: &[u32] = &[
    0xe3a000fe, // mov	r0, #254
    0xe3800cff, // orr	r0, r0, #65280
    0xe3800803, // orr	r0, r0, #196608
    0xe3a01007, // mov	r1, #7
    0xe3811805, // orr	r1, r1, #327680
    0xe6102f11, // sadd16	r2, r0, r1
    0xe10f8000, // mrs	r8, apsr
    0xe6503f11, // uadd16	r3, r0, r1
    0xe10f9000, // mrs	r9, apsr
    0xe6204f11, // qadd16	r4, r0, r1
    0xe6305f11, // shadd16	r5, r0, r1
    0xe6506f71, // usub16	r6, r0, r1
    0xe10fa000, // mrs	r10, apsr
    0xe6607f71, // uqsub16	r7, r0, r1
    0xef000000, // svc	#0x0
];

/// PAR_CROSS
pub const PAR_CROSS: &[u32] = &[
    0xe3a000fe, // mov	r0, #254
    0xe3800cff, // orr	r0, r0, #65280
    0xe3800803, // orr	r0, r0, #196608
    0xe3a01007, // mov	r1, #7
    0xe3811805, // orr	r1, r1, #327680
    0xe6102f31, // sasx	r2, r0, r1
    0xe10f8000, // mrs	r8, apsr
    0xe6103f51, // ssax	r3, r0, r1
    0xe10f9000, // mrs	r9, apsr
    0xe6505f31, // uasx	r5, r0, r1
    0xe10fa000, // mrs	r10, apsr
    0xe6506f51, // usax	r6, r0, r1
    0xe10fb000, // mrs	r11, apsr
    0xef000000, // svc	#0x0
];

/// PAR8
pub const PAR8: &[u32] = &[
    0xe3a000ff, // mov	r0, #255
    0xe3800c01, // orr	r0, r0, #256
    0xe380087f, // orr	r0, r0, #8323072
    0xe3800102, // orr	r0, r0, #-2147483648
    0xe3a01001, // mov	r1, #1
    0xe3811c01, // orr	r1, r1, #256
    0xe3811801, // orr	r1, r1, #65536
    0xe3811401, // orr	r1, r1, #16777216
    0xe6102f91, // sadd8	r2, r0, r1
    0xe10f8000, // mrs	r8, apsr
    0xe6803fb1, // sel	r3, r0, r1
    0xe6204f91, // qadd8	r4, r0, r1
    0xe6605f91, // uqadd8	r5, r0, r1
    0xe786f110, // usad8	r6, r0, r1
    0xe6507f91, // uadd8	r7, r0, r1
    0xe10f9000, // mrs	r9, apsr
    0xe650aff1, // usub8	r10, r0, r1
    0xe10fb000, // mrs	r11, apsr
    0xef000000, // svc	#0x0
];

/// MULHIGH
pub const MULHIGH: &[u32] = &[
    0xe3a00101, // mov	r0, #1073741824
    0xe3a01004, // mov	r1, #4
    0xe3a0200a, // mov	r2, #10
    0xe753f110, // smmul	r3, r0, r1
    0xe754f130, // smmulr	r4, r0, r1
    0xe7552110, // smmla	r5, r0, r1, r2
    0xe75621d0, // smmls	r6, r0, r1, r2
    0xe3a07103, // mov	r7, #-1073741824
    0xe758f117, // smmul	r8, r7, r1
    0xef000000, // svc	#0x0
];

/// DUALLONG
pub const DUALLONG: &[u32] = &[
    0xe3a000fe, // mov	r0, #254
    0xe3800cff, // orr	r0, r0, #65280
    0xe3800803, // orr	r0, r0, #196608
    0xe3a01007, // mov	r1, #7
    0xe3811805, // orr	r1, r1, #327680
    0xe3a06064, // mov	r6, #100
    0xe3a07000, // mov	r7, #0
    0xe7476110, // smlald	r6, r7, r0, r1
    0xe3a08064, // mov	r8, #100
    0xe3a09000, // mov	r9, #0
    0xe7498150, // smlsld	r8, r9, r0, r1
    0xe3a0a000, // mov	r10, #0
    0xe3e0b000, // mvn	r11, #0
    0xe74ba110, // smlald	r10, r11, r0, r1
    0xef000000, // svc	#0x0
];

/// CLZ
pub const CLZ: &[u32] = &[
    0xe3a00010, // mov	r0, #16
    0xe16f1f10, // clz	r1, r0
    0xef000000, // svc	#0x0
];
