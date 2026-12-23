// One small firmware. Each macro adds one mistake of the startup code.
typedef __UINT32_TYPE__ u32;
extern "C" { extern u32 _estack; void Reset_Handler(void); void __libc_init_array(void); void _init(void){} void _fini(void){} void asm_handler(void);
void tick(void){} void hang(void){for(;;);} }
volatile float x=1.5f; volatile int out;
struct Led{int pin; Led(int p):pin(p){out=p;}}; Led led(7);
#define REG(a) (*(volatile u32*)a)
__asm__(".syntax unified\n.thumb\n.section .text.asm,\"ax\"\n.global asm_handler\n"
#ifndef NOTHUMB
".thumb_func\n"
#endif
"asm_handler: bx lr\n");
int main(void){
#ifndef NOFLOAT
 x=x*2.0f;
#endif
 out=led.pin; for(;;); }
void Reset_Handler(void){
#ifndef NOFPU
 REG(0xE000ED88)|=0xF<<20;
#endif
#ifdef VTOR
 REG(0xE000ED08)=VTOR;
#endif
#ifndef NOCTORS
 __libc_init_array();
#endif
 main(); }
__attribute__((section(".vectors"),used)) void(*const vectors[20])(void)={(void(*)(void))&_estack,Reset_Handler,hang,hang,hang,hang,hang,0,0,0,0,hang,hang,0,hang,tick,asm_handler,tick,tick,tick};
