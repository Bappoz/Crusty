#include <stdio.h>
#include <stdlib.h>
struct A{int x;}; struct B{struct A a; int y[2];}; int main(){struct B b; b.a.x=1; b.y[1]=2; b.y[0]=3; printf("%d\n",b.a.x+b.y[0]*10+b.y[1]*100); return 0;}