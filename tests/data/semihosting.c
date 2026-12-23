/* Built by tests/external.rs with -D options, one for each kind of semihosting. */
#include <stdio.h>
#include <stdint.h>
extern unsigned _stack_top; int main(void); extern void initialise_monitor_handles(void);
#ifdef CHECKED
#define DBG (*(volatile uint32_t*)0xE000EDF0 & 1)
#else
#define DBG 1
#endif
void Reset_Handler(void){ main(); for(;;); }
void HardFault_Handler(void){
#ifdef HANDLER
 uint32_t*f; __asm__("mrs %0, msp":"=r"(f)); if(*(volatile uint16_t*)f[6]==0xBEAB){ f[6]+=2; return; }
#endif
 for(;;); }
__attribute__((section(".vectors"),used)) void*const v[16]={&_stack_top,Reset_Handler,HardFault_Handler,HardFault_Handler};
volatile int x;
int main(void){
#ifdef INIT
 if(DBG) initialise_monitor_handles();
#endif
#ifdef PRINT
 printf("hello %d\n",x);
#endif
#ifdef DATA
 static const uint16_t t[]={0xBEAB,0xBEAB,1}; x=t[x&1];
#endif
#ifdef INLINE
 if(DBG){ register int r0 __asm__("r0")=4; register const char*r1 __asm__("r1")="hi"; __asm__ volatile("bkpt 0xab"::"r"(r0),"r"(r1):"memory"); }
#endif
 for(;;)x++; }
